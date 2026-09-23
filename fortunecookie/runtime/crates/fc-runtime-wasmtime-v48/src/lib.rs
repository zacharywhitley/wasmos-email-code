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

use fc_broker::{Constraint, EffectiveGrant, InterfaceId, RequestedGrant};
use fc_broker_registry::BrokerRegistry;
use fc_context::{
    aggregate_decision, Attribute, AttributeValue, Decision, DenyReason, Explanation,
    ExplanationDetail, Severity,
};
use fc_manifest::{ComponentDecl, ComponentRole, Manifest, Principal};
use fc_principal_resolver::PrincipalResolverRegistry;
use fc_runtime::{
    ConfigOverride, DelegationResult, EmptyGrantProvider, GrantProvider, RuntimeResult, ScopeHint,
};
use fc_signature::{Algorithm, SignatureTable};
use fc_verify::Verification;
use sha2::{Digest, Sha256, Sha384, Sha512};
use sha3::{Sha3_256, Sha3_384, Sha3_512};
use thiserror::Error;

use wasmtime::component::{Component, InstancePre, Linker, Resource, ResourceTable};
use wasmtime::{Engine, Store};

// ---------------------------------------------------------------------------
// Generated bindings — the FC-0004 verifier world sourced from the
// workspace-canonical `wit/core/` (`fortunecookie:core@0.1.0`).
// ---------------------------------------------------------------------------

// The wasmtime::component::bindgen! macro expands into a tree of pub
// modules, traits, and enum types the crate-level `#![deny(missing_docs)]`
// would reject one-by-one. Wrapping the expansion in a private module
// lets us `#[allow(missing_docs)]` the generated surface once, without
// leaking that allowance to the rest of the crate.
#[allow(missing_docs)]
mod generated {
    // The `with:` mapping points the resource `ctx` at our host-side
    // [`super::Ctx`] type. Wrapped in a submodule so [`super`] resolves
    // to the crate root where [`super::Ctx`] lives.
    //
    // The `path` argument is resolved by bindgen relative to
    // `CARGO_MANIFEST_DIR` (i.e. this crate's directory). Reaching up
    // three levels lands at the repository root, so `wit/core` is the
    // canonical FC-0004 slice under `fortunecookie:core@0.1.0`.
    wasmtime::component::bindgen!({
        world: "verifier",
        // The widened `verifier` world imports WASI clocks, random,
        // and the `wasi:io/poll` transitive dep pulled in by
        // `wasi:clocks/monotonic-clock`. Their WIT lives in
        // `wit/core/deps/{clocks,random,io}/`, materialised by
        // `make wit-deps` per FC-0009 § WASI version pins. The
        // FortuneCookie sibling packages the verifier world also
        // imports (`fortunecookie:evidence`,
        // `fortunecookie:authorization`) are linked under
        // `wit/core/deps/{evidence,authorization}/` by the
        // `wit-deps-link` Makefile target. The deps tree is
        // gitignored — a fresh clone runs `make wit-deps` before
        // `cargo build`.
        path: "../../../wit/core",
        with: {
            // The bindgen `with` walker (see
            // `wasmtime_wit_bindgen::lookup_keys`) renders resource keys
            // as `<ns>:<pkg>/<interface>[@<version>].<resource>`.
            //
            // The `ctx` resource now lives in the shared
            // `fortunecookie:types@0.1.0` sibling package (see
            // `wit/types/context.wit`). `fortunecookie:core/context`
            // remains as a re-export shim so downstream `use context.{ctx}`
            // calls under `wit/core/` still resolve — but the owning
            // interface (and thus the bindgen key) is the one in the
            // shared package. Placing `ctx` here was what previously
            // held the FC-0009 authorize interface from taking a
            // `borrow<ctx>`: authorization couldn't reach into core
            // without closing a package-level dependency cycle.
            "fortunecookie:types/context@0.1.0.ctx": super::Ctx,
            // Reuse wasmtime-wasi's canonical bindings for the widened
            // WASI baseline imports declared in the `verifier` world
            // (FC-0004 § World). The `Host` traits are implemented on
            // wasmtime-wasi's own context types; the trivial delegating
            // impls on [`WasmtimeHost`] below forward those calls to
            // `WasiCtx::random()` / `WasiCtx::clocks()` / the wasi-io
            // `ResourceTable` so the bindgen-generated
            // `Verifier::add_to_linker` succeeds.
            //
            // Aliasing `wasi:io/poll` to wasmtime-wasi's sync bindings
            // is what lets `wasi:clocks/monotonic-clock` return a
            // pollable whose resource identity — `DynPollable` — is
            // shared with the pollables that `add_to_linker_sync`
            // registers, so a guest that mixes both sources of
            // pollables observes a single, consistent resource table.
            "wasi:random/random@0.2.6": wasmtime_wasi::p2::bindings::random::random,
            "wasi:clocks/wall-clock@0.2.6": wasmtime_wasi::p2::bindings::clocks::wall_clock,
            "wasi:clocks/monotonic-clock@0.2.6": wasmtime_wasi::p2::bindings::clocks::monotonic_clock,
            "wasi:io/poll@0.2.6": wasmtime_wasi::p2::bindings::sync::io::poll,
        },
        // The generated ctx host trait methods can fail (bad resource
        // handle → wasmtime::Error). Mark imports trappable so the
        // trait signatures return `wasmtime::Result<T>` instead of a
        // bare `T`.
        imports: { default: trappable },
    });
}

use generated::exports::fortunecookie::authorization::authorizer as wit_authorizer_export;
use generated::exports::fortunecookie::core::delegate as wit_delegate_export;
use generated::exports::fortunecookie::core::explain as wit_explain_export;
use generated::exports::fortunecookie::core::produce as wit_produce_export;
use generated::exports::fortunecookie::core::verify as wit_verify_export;
use generated::fortunecookie::authorization::grants as wit_grants;
use generated::fortunecookie::broker::registry as wit_registry;
use generated::fortunecookie::core::{context as wit_context, types as wit_types};
use generated::fortunecookie::evidence::signatures as wit_signatures;
// The `ctx` resource now sits in the shared `fortunecookie:types`
// sibling package (see `wit/types/context.wit` and the module-level
// comment on the bindgen `with` mapping). `wit_context` (above) is the
// re-export shim in `fortunecookie:core/context` and carries no `HostCtx`
// trait — that lives on the owning interface bindgen path aliased here.
use generated::fortunecookie::types::context as wit_shared_context;
// `fortunecookie:types@0.1.0` is the shared FC-0004 vocabulary
// (`component-id`, `posix-time`, `severity`, `explanation-detail`,
// `explanation`). `fortunecookie:core/types` `use`-imports the same
// symbols and downstream `wit/core/` files continue to reference them
// through `wit_types`; the alias here exists so the trivial
// bindgen-required marker `impl` further down can name the new
// generated Host trait.
use generated::fortunecookie::types::types as wit_shared_types;
use generated::Verifier;

/// Internal alias for the bindgen-generated delegation-result shape
/// returned across the guest ABI. The public
/// [`WasmtimeExecutor::execute_delegate`] and the
/// [`fc_runtime::RuntimeResult::delegations`] surface both project this
/// through [`delegation_result_from_wit`] into the native
/// [`fc_runtime::DelegationResult`], so callers never observe the
/// bindgen type directly.
type WitDelegationResult = wit_delegate_export::DelegationResult;

/// Host-owned state for a single `fortunecookie:core/context.ctx`
/// resource handle. The runtime constructs one per Verify invocation and
/// hands the guest a borrowed handle for the duration of `verify`.
///
/// Cross-Verify state (framing attributes, config) lives on
/// [`WasmtimeHost`]; this struct is deliberately lean — a resource handle
/// pointing at that shared state, plus the running component's name.
#[derive(Debug)]
pub struct Ctx {
    /// Declared name of the component this ctx belongs to
    /// (matches [`fc_manifest::ComponentDecl::name`]).
    component_name: String,
    /// Per-component config declared in the manifest.
    config: std::collections::BTreeMap<String, fc_manifest::ConfigValue>,
}

/// Host state stored in the wasmtime [`wasmtime::Store`] for every
/// Verify invocation. Owns the `ctx` resource table plus the WASI
/// baseline, and carries per-verification framing (cookie id, wall
/// clock, framing attribute bag), the parsed FC-0006 signature table,
/// and the FC-0009 effective grant set the guest observes through
/// `fortunecookie:evidence/signatures` and
/// `fortunecookie:authorization/grants`.
pub struct WasmtimeHost {
    /// Resource-table backing the guest-visible `ctx` handle. Guests
    /// receive a [`Resource<Ctx>`] and the host resolves it back through
    /// this table.
    table: ResourceTable,
    /// WASI baseline (clocks + random) — configured via
    /// [`wasmtime_wasi::WasiCtxBuilder`] once per Verify.
    wasi_ctx: wasmtime_wasi::WasiCtx,
    /// SHA-256 of the manifest under verification. Surfaced to the
    /// guest through `ctx.cookie-id()`.
    cookie_id: [u8; 32],
    /// Ancestry chain of the cookie under verification, root-first,
    /// excluding the current cookie. Sourced from
    /// [`fc_verify::Verification::delegation_chain`] and surfaced to
    /// the guest through `ctx.delegation-chain()`.
    delegation_chain: Vec<[u8; 32]>,
    /// `now` value the guest sees through `ctx.now()`. Sourced from
    /// [`WasmtimeExecutor::with_now`].
    now: i64,
    /// The framing attribute bag — seeded with `fc.cookie.id` and
    /// `fc.cookie.issuer`. Surfaced to the guest through `ctx.get()`
    /// and `ctx.all()`.
    attributes: std::collections::BTreeMap<String, fc_context::AttributeValue>,
    /// The FC-0006 signature table parsed at admission — surfaced to
    /// guests through `fortunecookie:evidence/signatures`. Each entry's
    /// position in [`SignatureTable::entries`] doubles as its
    /// `signature-id.index`.
    signatures: SignatureTable,
    /// Indices into [`Self::signatures`] whose principal matched a
    /// trusted signer (structural equality against the verifier's
    /// trust list) — surfaced to the guest through
    /// `fortunecookie:evidence/signatures.is-trusted(id)`.
    trusted_signers: Vec<usize>,
    /// Indices into [`Self::signatures`] whose signature verified
    /// cryptographically at admission time — surfaced to the guest as
    /// an evidence entry with `kind = "fc.verified"` and through
    /// `fortunecookie:evidence/signatures.is-verified(id)`.
    verified_signatures: Vec<usize>,
    /// COSE external-AAD bytes for the artifact's envelope version.
    /// Returned to guests through
    /// `fortunecookie:evidence/signatures.get-external-aad`.
    external_aad: Vec<u8>,
    /// Effective grants materialised for this verification — surfaced
    /// to guests through `fortunecookie:authorization/grants`.
    grants: Vec<EffectiveGrant>,
    /// FC-0015 broker registry — the interface-id → broker index the
    /// runtime uses to discover the concrete broker owning an
    /// [`EffectiveGrant`]'s interface. Stored on the wasmtime `Store`
    /// host state so future Host impls (e.g. a dynamic-acquisition
    /// interface) can look brokers up by interface-id without threading
    /// them through the call site.
    ///
    /// Every host carries the executor's configured
    /// [`Arc<BrokerRegistry>`]; the default is an empty registry so
    /// callers that never registered a broker still get a valid handle.
    /// The registry is intentionally shared — [`BrokerRegistry`] is
    /// immutable after start-up (FC-0015 § Threading), so cloning the
    /// [`Arc`] is cheap and safe across concurrent Verify invocations.
    broker_registry: Arc<BrokerRegistry>,
}

impl WasmtimeHost {
    /// Construct a fresh host state for one Verify invocation.
    #[allow(clippy::too_many_arguments)]
    fn new(
        cookie_id: [u8; 32],
        delegation_chain: Vec<[u8; 32]>,
        now: i64,
        attributes: std::collections::BTreeMap<String, fc_context::AttributeValue>,
        signatures: SignatureTable,
        trusted_signers: Vec<usize>,
        verified_signatures: Vec<usize>,
        external_aad: Vec<u8>,
        grants: Vec<EffectiveGrant>,
        broker_registry: Arc<BrokerRegistry>,
    ) -> Self {
        Self {
            table: ResourceTable::new(),
            wasi_ctx: wasmtime_wasi::WasiCtxBuilder::new().build(),
            cookie_id,
            delegation_chain,
            now,
            attributes,
            signatures,
            trusted_signers,
            verified_signatures,
            external_aad,
            grants,
            broker_registry,
        }
    }

    /// The broker registry threaded into this store's host state.
    ///
    /// Consumed by the guest-visible reflection surface
    /// (`fortunecookie:broker/registry` — see the `wit_registry::Host`
    /// impl below) and by future dynamic-acquisition Host impls that
    /// need to look up the concrete broker owning an
    /// [`EffectiveGrant`]'s interface. The accessor is `pub(crate)`
    /// because the surface is only meant to be consumed by Host impls
    /// in this crate; embedders reach the registry through their
    /// configured [`Arc<BrokerRegistry>`] handle directly.
    pub(crate) fn broker_registry(&self) -> &Arc<BrokerRegistry> {
        &self.broker_registry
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
// Host trait implementations — bind bindgen-generated Host / HostCtx onto
// WasmtimeHost so the ctx resource methods reach the state above.
// ---------------------------------------------------------------------------

impl wit_types::Host for WasmtimeHost {}

// Bindgen requires a marker `Host` impl for every interface the
// generated tree touches, even when the interface only exports type
// aliases (no functions). The shared FC-0004 vocabulary now lives in
// `fortunecookie:types@0.1.0`; this empty impl satisfies the bindgen
// bound the same way `wit_types::Host` does above.
impl wit_shared_types::Host for WasmtimeHost {}

impl wit_context::Host for WasmtimeHost {}

// The owning interface for the `ctx` resource lives in
// `fortunecookie:types/context`; bindgen requires a marker `Host` impl
// for it in addition to the empty core-side re-export shim above.
impl wit_shared_context::Host for WasmtimeHost {}

// Delegate the widened FC-0004 `wasi:random/random@0.2.6` import onto
// wasmtime-wasi's own `WasiRandomCtx` implementation, sourced from the
// [`wasmtime_wasi::WasiCtx`] this host already carries. Guests that
// import `wasi:random/random` see the standard CSPRNG-backed
// implementation; guests that don't reference it pay no cost.
impl wasmtime_wasi::p2::bindings::random::random::Host for WasmtimeHost {
    fn get_random_bytes(&mut self, len: u64) -> wasmtime::Result<Vec<u8>> {
        wasmtime_wasi::p2::bindings::random::random::Host::get_random_bytes(
            self.wasi_ctx.random(),
            len,
        )
    }

    fn get_random_u64(&mut self) -> wasmtime::Result<u64> {
        wasmtime_wasi::p2::bindings::random::random::Host::get_random_u64(self.wasi_ctx.random())
    }
}

// Delegate the widened FC-0004 `wasi:clocks/wall-clock@0.2.6` import
// onto wasmtime-wasi's `WasiClocksCtxView` implementation. The
// underlying wall-clock provider is configured by the
// [`wasmtime_wasi::WasiCtxBuilder`] this host constructs at startup;
// guests observe the process wall clock unless the runtime is
// reconfigured with an alternative implementation.
impl wasmtime_wasi::p2::bindings::clocks::wall_clock::Host for WasmtimeHost {
    fn now(
        &mut self,
    ) -> wasmtime::Result<wasmtime_wasi::p2::bindings::clocks::wall_clock::Datetime> {
        let mut view = wasmtime_wasi::clocks::WasiClocksCtxView {
            table: &mut self.table,
            ctx: self.wasi_ctx.clocks(),
        };
        wasmtime_wasi::p2::bindings::clocks::wall_clock::Host::now(&mut view)
    }

    fn resolution(
        &mut self,
    ) -> wasmtime::Result<wasmtime_wasi::p2::bindings::clocks::wall_clock::Datetime> {
        let mut view = wasmtime_wasi::clocks::WasiClocksCtxView {
            table: &mut self.table,
            ctx: self.wasi_ctx.clocks(),
        };
        wasmtime_wasi::p2::bindings::clocks::wall_clock::Host::resolution(&mut view)
    }
}

// Delegate the widened FC-0004 `wasi:clocks/monotonic-clock@0.2.6`
// import the same way `wall-clock` above is delegated. The
// bindgen-generated Host trait signatures use
// `Instant`/`Duration` type aliases from the aliased module and
// return `Resource<DynPollable>` — the pollable resource identity
// wasmtime-wasi's own `wasi:io/poll` registration also uses, so
// guests that mix pollables from both sources see one coherent
// resource table.
impl wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Host for WasmtimeHost {
    fn now(
        &mut self,
    ) -> wasmtime::Result<wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Instant> {
        let mut view = wasmtime_wasi::clocks::WasiClocksCtxView {
            table: &mut self.table,
            ctx: self.wasi_ctx.clocks(),
        };
        wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Host::now(&mut view)
    }

    fn resolution(
        &mut self,
    ) -> wasmtime::Result<wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Instant> {
        let mut view = wasmtime_wasi::clocks::WasiClocksCtxView {
            table: &mut self.table,
            ctx: self.wasi_ctx.clocks(),
        };
        wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Host::resolution(&mut view)
    }

    fn subscribe_instant(
        &mut self,
        when: wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Instant,
    ) -> wasmtime::Result<Resource<wasmtime_wasi::p2::DynPollable>> {
        let mut view = wasmtime_wasi::clocks::WasiClocksCtxView {
            table: &mut self.table,
            ctx: self.wasi_ctx.clocks(),
        };
        wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Host::subscribe_instant(
            &mut view, when,
        )
    }

    fn subscribe_duration(
        &mut self,
        duration: wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Duration,
    ) -> wasmtime::Result<Resource<wasmtime_wasi::p2::DynPollable>> {
        let mut view = wasmtime_wasi::clocks::WasiClocksCtxView {
            table: &mut self.table,
            ctx: self.wasi_ctx.clocks(),
        };
        wasmtime_wasi::p2::bindings::clocks::monotonic_clock::Host::subscribe_duration(
            &mut view, duration,
        )
    }
}

// Delegate the aliased `wasi:io/poll@0.2.6` Host + HostPollable
// traits onto wasmtime-wasi's `ResourceTable` implementation. Only
// the sync poll surface is aliased here — the `Verifier::add_to_linker`
// bindgen call uses the sync signatures, and the runtime never spins
// an async executor.
impl wasmtime_wasi::p2::bindings::sync::io::poll::Host for WasmtimeHost {
    fn poll(
        &mut self,
        pollables: Vec<Resource<wasmtime_wasi::p2::DynPollable>>,
    ) -> wasmtime::Result<Vec<u32>> {
        wasmtime_wasi::p2::bindings::sync::io::poll::Host::poll(&mut self.table, pollables)
    }
}

impl wasmtime_wasi::p2::bindings::sync::io::poll::HostPollable for WasmtimeHost {
    fn block(
        &mut self,
        pollable: Resource<wasmtime_wasi::p2::DynPollable>,
    ) -> wasmtime::Result<()> {
        wasmtime_wasi::p2::bindings::sync::io::poll::HostPollable::block(&mut self.table, pollable)
    }

    fn ready(
        &mut self,
        pollable: Resource<wasmtime_wasi::p2::DynPollable>,
    ) -> wasmtime::Result<bool> {
        wasmtime_wasi::p2::bindings::sync::io::poll::HostPollable::ready(&mut self.table, pollable)
    }

    fn drop(&mut self, pollable: Resource<wasmtime_wasi::p2::DynPollable>) -> wasmtime::Result<()> {
        wasmtime_wasi::p2::bindings::sync::io::poll::HostPollable::drop(&mut self.table, pollable)
    }
}

// ---------------------------------------------------------------------------
// FortuneCookie sibling-package imports — FC-0006 Stage 2 evidence and
// FC-0009 authorization grants surfaced to guests.
//
// The FC-0004 verifier world imports `fortunecookie:evidence/signatures`
// and `fortunecookie:authorization/grants`. Both are wired against the
// per-verification host state assembled in [`WasmtimeExecutor::execute`]:
//
// * `signatures` reads directly from the [`fc_signature::SignatureTable`]
//   already parsed by `fc-verify`. Verified-at-admission entries are
//   surfaced through `get-evidence` with `kind = "fc.verified"`.
// * `grants` reads the effective grant set the executor's
//   [`GrantProvider`] returned for this cookie id — an empty set when
//   no broker is configured (the [`EmptyGrantProvider`] default).
// ---------------------------------------------------------------------------

/// Custom evidence `kind` marker set by the host to indicate an entry
/// that verified cryptographically at admission time. The `data` field
/// carries a single byte `0x01`.
const EVIDENCE_KIND_VERIFIED: &str = "fc.verified";

/// Human-readable enumeration of the IANA hash names
/// [`WasmtimeHost::get_signed_digest`] recognises. Used verbatim in the
/// error message so guests receiving `Err` can enumerate the supported
/// set without a separate discovery call, and so the error text is
/// stable across releases (test suites match on this exact phrase).
const SUPPORTED_HASH_NAMES: &str = "sha-256, sha-384, sha-512, sha3-256, sha3-384, sha3-512";

impl wit_signatures::Host for WasmtimeHost {
    fn list(&mut self) -> wasmtime::Result<Vec<wit_signatures::SignatureId>> {
        Ok(self
            .signatures
            .entries
            .iter()
            .enumerate()
            .map(|(i, _)| wit_signatures::SignatureId { index: i as u32 })
            .collect())
    }

    fn info(
        &mut self,
        id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<wit_signatures::SignatureInfo> {
        let entry = self
            .signatures
            .entries
            .get(id.index as usize)
            .ok_or_else(|| out_of_range_signature(id.index))?;
        Ok(wit_signatures::SignatureInfo {
            signer: render_signature_principal(&entry.signer),
            algorithm: algorithm_name(entry.algorithm).to_string(),
            kid: entry.kid.clone(),
            issued_at: entry.issued_at,
        })
    }

    fn get_signature(&mut self, id: wit_signatures::SignatureId) -> wasmtime::Result<Vec<u8>> {
        let entry = self
            .signatures
            .entries
            .get(id.index as usize)
            .ok_or_else(|| out_of_range_signature(id.index))?;
        Ok(entry.signature.clone())
    }

    fn get_protected_header(
        &mut self,
        id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<Vec<u8>> {
        let entry = self
            .signatures
            .entries
            .get(id.index as usize)
            .ok_or_else(|| out_of_range_signature(id.index))?;
        Ok(entry.protected_header_bytes.clone())
    }

    fn get_signed_payload(&mut self) -> wasmtime::Result<Vec<u8>> {
        Ok(self.signatures.payload.clone())
    }

    fn get_signed_digest(&mut self, algorithm: String) -> wasmtime::Result<Vec<u8>> {
        // IANA hash-name comparison is case-insensitive per the IANA
        // registry; normalising to lower-case gives us that. The dashed
        // form (`sha-256`, `sha-384`, `sha-512`) is the canonical IANA
        // registry key (RFC 6920 §5); the un-dashed alias (`sha256`,
        // `sha384`, `sha512`) is accepted for signers that follow the
        // OpenSSL / JOSE convention. SHA-3 names are already dashed on
        // the wire (`sha3-256`, …) so there is no alias to accept.
        let normalised = algorithm.to_ascii_lowercase();
        let payload = &self.signatures.payload;
        match normalised.as_str() {
            "sha-256" | "sha256" => {
                let mut hasher = Sha256::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha-384" | "sha384" => {
                let mut hasher = Sha384::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha-512" | "sha512" => {
                let mut hasher = Sha512::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha3-256" => {
                let mut hasher = Sha3_256::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha3-384" => {
                let mut hasher = Sha3_384::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha3-512" => {
                let mut hasher = Sha3_512::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            other => Err(wasmtime::Error::msg(format!(
                "fortunecookie:evidence/signatures.get-signed-digest: unsupported hash \
                 name {other:?} (supported: {SUPPORTED_HASH_NAMES})"
            ))),
        }
    }

    fn get_evidence(
        &mut self,
        id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<Vec<wit_signatures::EvidenceEntry>> {
        let entry = self
            .signatures
            .entries
            .get(id.index as usize)
            .ok_or_else(|| out_of_range_signature(id.index))?;
        // Two-part surface, emitted in this exact order (FC-0006 §
        // Registered evidence labels):
        //
        // 1. A host-generated "fc.verified" tag — always first —
        //    recording whether this entry verified cryptographically at
        //    admission. The `data` byte is `0x01` for verified, `0x00`
        //    for structural-only trust.
        // 2. Every `fc_signature::EvidenceEntry` parsed off this
        //    `COSE_Signature` protected header, in the exact wire order
        //    fc-signature preserved. The pass-through is 1:1: `kind` and
        //    `data` are lifted verbatim, so recognised classes
        //    (`x5chain`, `rekor-inclusion`, `tpm-attestation`) surface
        //    under their FC-0006 slugs and unrecognised numeric labels
        //    surface under `cose-header-<N>`.
        let idx = id.index as usize;
        let verified = self.verified_signatures.contains(&idx);
        let mut out: Vec<wit_signatures::EvidenceEntry> =
            Vec::with_capacity(1 + entry.evidence.len());
        out.push(wit_signatures::EvidenceEntry {
            kind: EVIDENCE_KIND_VERIFIED.to_string(),
            data: vec![u8::from(verified)],
        });
        for extra in &entry.evidence {
            out.push(wit_signatures::EvidenceEntry {
                kind: extra.kind.clone(),
                data: extra.data.clone(),
            });
        }
        Ok(out)
    }

    fn get_external_aad(&mut self) -> wasmtime::Result<Vec<u8>> {
        Ok(self.external_aad.clone())
    }

    fn is_trusted(&mut self, id: wit_signatures::SignatureId) -> wasmtime::Result<bool> {
        // Range-check first so a bogus handle surfaces as a trap
        // instead of silently returning `false` — same defensive
        // policy the other id-taking accessors above use.
        let idx = id.index as usize;
        if idx >= self.signatures.entries.len() {
            return Err(out_of_range_signature(id.index));
        }
        Ok(self.trusted_signers.contains(&idx))
    }

    fn is_verified(&mut self, id: wit_signatures::SignatureId) -> wasmtime::Result<bool> {
        let idx = id.index as usize;
        if idx >= self.signatures.entries.len() {
            return Err(out_of_range_signature(id.index));
        }
        Ok(self.verified_signatures.contains(&idx))
    }
}

impl wit_grants::Host for WasmtimeHost {
    fn list(&mut self) -> wasmtime::Result<Vec<wit_grants::EffectiveGrant>> {
        Ok(self.grants.iter().map(effective_grant_to_wit).collect())
    }

    fn grant_for(
        &mut self,
        iface: wit_grants::InterfaceId,
    ) -> wasmtime::Result<Option<wit_grants::EffectiveGrant>> {
        let needle = canonical_wit_iface(&iface);
        let hit = self
            .grants
            .iter()
            .find(|g| g.interface.canonical() == needle)
            .map(effective_grant_to_wit);
        Ok(hit)
    }
}

// FC-0015 § Migration path step 4 — guest-visible reflection over the
// runtime's broker registry. Reads the [`Arc<BrokerRegistry>`] this
// store's host state carries; the registry is immutable after
// start-up (FC-0015 § Threading) so the lookups here never block.
//
// The reflection surface is deliberately narrow: `list-interfaces`
// mirrors [`BrokerRegistry::known_interfaces`] (already sorted by
// canonical form), and `has` is the same `HashMap` lookup
// [`BrokerRegistry::get`] performs. Neither method exposes broker
// values or per-broker state — that stays gated behind the typed
// broker interfaces.
impl wit_registry::Host for WasmtimeHost {
    fn list_interfaces(&mut self) -> wasmtime::Result<Vec<wit_registry::InterfaceId>> {
        Ok(self
            .broker_registry()
            .known_interfaces()
            .iter()
            .map(broker_iface_to_wit)
            .collect())
    }

    fn has(&mut self, iface: wit_registry::InterfaceId) -> wasmtime::Result<bool> {
        let needle = wit_iface_to_broker(&iface);
        Ok(self.broker_registry().get(&needle).is_some())
    }
}

fn out_of_range_signature(index: u32) -> wasmtime::Error {
    wasmtime::Error::msg(format!(
        "fortunecookie:evidence/signatures: signature-id.index {index} is out of range for \
         the current signature table"
    ))
}

fn algorithm_name(alg: Algorithm) -> &'static str {
    match alg {
        Algorithm::EdDSA => "EdDSA",
        Algorithm::ES256 => "ES256",
        Algorithm::ES384 => "ES384",
        Algorithm::PS256 => "PS256",
    }
}

fn render_signature_principal(p: &fc_signature::Principal) -> String {
    match p {
        fc_signature::Principal::DidWeb(s) => format!("did:web:{}", s),
        fc_signature::Principal::DidKey(s) => format!("did:key:{}", s),
        fc_signature::Principal::Spiffe(s) => format!("spiffe:{}", s),
        fc_signature::Principal::Opaque(s) => format!("opaque:{}", s),
    }
}

fn canonical_wit_iface(iface: &wit_grants::InterfaceId) -> String {
    format!(
        "{}:{}/{}@{}",
        iface.namespace, iface.package, iface.interface, iface.version
    )
}

/// Bridge an [`fc_broker::InterfaceId`] into the WIT record surfaced by
/// `fortunecookie:broker/registry.list-interfaces`. `wit_registry::InterfaceId`
/// is a bindgen-generated alias for `wit_grants::InterfaceId` — they
/// share one type — so this helper is also the projection used when
/// echoing back a broker registry entry through the reflection API.
fn broker_iface_to_wit(iface: &fc_broker::InterfaceId) -> wit_registry::InterfaceId {
    wit_registry::InterfaceId {
        namespace: iface.namespace.clone(),
        package: iface.package.clone(),
        interface: iface.interface.clone(),
        version: iface.version.clone(),
    }
}

/// Inverse of [`broker_iface_to_wit`]: lift a WIT `interface-id` back
/// into the [`fc_broker::InterfaceId`] the registry indexes under.
fn wit_iface_to_broker(iface: &wit_registry::InterfaceId) -> fc_broker::InterfaceId {
    fc_broker::InterfaceId::new(
        &iface.namespace,
        &iface.package,
        &iface.interface,
        &iface.version,
    )
}

fn effective_grant_to_wit(g: &EffectiveGrant) -> wit_grants::EffectiveGrant {
    wit_grants::EffectiveGrant {
        interface: wit_grants::InterfaceId {
            namespace: g.interface.namespace.clone(),
            package: g.interface.package.clone(),
            interface: g.interface.interface.clone(),
            version: g.interface.version.clone(),
        },
        resource: g.resource.clone(),
        operations: g.operations.clone(),
        constraints: g.constraints.iter().map(constraint_to_wit).collect(),
        expires_at: g.expires_at,
        provenance: wit_grants::GrantProvenance {
            cookie_id: g.provenance.cookie_id.to_vec(),
            signers: g
                .provenance
                .signers
                .iter()
                .map(|s| wit_grants::SignerRef {
                    kind: s.kind.clone(),
                    value: s.value.clone(),
                })
                .collect(),
            delegation_chain: g.provenance.delegation_chain.map(|d| d.to_vec()),
            issued_at: g.provenance.issued_at,
        },
    }
}

fn constraint_to_wit(c: &Constraint) -> wit_grants::Constraint {
    match c {
        Constraint::StringValue(k, v) => {
            wit_grants::Constraint::StringValue((k.clone(), v.clone()))
        }
        Constraint::BytesValue(k, v) => wit_grants::Constraint::BytesValue((k.clone(), v.clone())),
        Constraint::IntegerValue(k, v) => wit_grants::Constraint::IntegerValue((k.clone(), *v)),
        Constraint::BooleanValue(k, v) => wit_grants::Constraint::BooleanValue((k.clone(), *v)),
        Constraint::ListStringValue(k, v) => {
            wit_grants::Constraint::ListStringValue((k.clone(), v.clone()))
        }
    }
}

impl wit_shared_context::HostCtx for WasmtimeHost {
    fn self_name(&mut self, this: Resource<Ctx>) -> wasmtime::Result<String> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.component_name.clone())
    }

    fn cookie_id(&mut self, _this: Resource<Ctx>) -> wasmtime::Result<Vec<u8>> {
        Ok(self.cookie_id.to_vec())
    }

    fn delegation_chain(&mut self, _this: Resource<Ctx>) -> wasmtime::Result<Vec<Vec<u8>>> {
        Ok(self.delegation_chain.iter().map(|id| id.to_vec()).collect())
    }

    fn now(&mut self, _this: Resource<Ctx>) -> wasmtime::Result<i64> {
        Ok(self.now)
    }

    fn get(
        &mut self,
        _this: Resource<Ctx>,
        key: String,
    ) -> wasmtime::Result<Option<wit_types::AttributeValue>> {
        Ok(self.attributes.get(&key).cloned().map(attribute_to_wit))
    }

    fn all(&mut self, _this: Resource<Ctx>) -> wasmtime::Result<wit_types::Attributes> {
        let mut entries: Vec<wit_types::Attribute> = self
            .attributes
            .iter()
            .map(|(k, v)| wit_types::Attribute {
                key: k.clone(),
                value: attribute_to_wit(v.clone()),
            })
            .collect();
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(wit_types::Attributes { entries })
    }

    fn config(
        &mut self,
        this: Resource<Ctx>,
        key: String,
    ) -> wasmtime::Result<Option<wit_types::AttributeValue>> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.config.get(&key).and_then(config_value_to_wit))
    }

    fn log(
        &mut self,
        _this: Resource<Ctx>,
        _severity: wit_types::Severity,
        _message: String,
    ) -> wasmtime::Result<()> {
        // Advisory sink — scaffold discards. A follow-on pass routes to
        // fc_audit.
        Ok(())
    }

    fn drop(&mut self, this: Resource<Ctx>) -> wasmtime::Result<()> {
        let _ = self.table.delete(this)?;
        Ok(())
    }
}

/// Register the ctx resource and every ctx method under the
/// `fortunecookie:core/context@0.1.0` shim path. The wave-10 WIT move
/// put the ctx resource in `fortunecookie:types/context@0.1.0` so the
/// FC-0009 authorize export could take `borrow<ctx>` without closing a
/// package-level cycle; the `wit/core/context.wit` shim still
/// re-exports the resource so downstream `use context.{ctx}` in
/// `wit/core/` keeps resolving, but bindgen only registers the
/// resource-drop and ctx methods under the owning types-package path.
///
/// Guest components — including the hand-authored WAT fixtures in this
/// crate's tests, the wave-9 `wasm-fs-cookie` example, and any earlier
/// build authored against the pre-move WIT — still import
/// `[resource-drop]ctx` and every `[method]ctx.*` func from the shim
/// path. Aliasing them under the shim's linker instance keeps both
/// spellings resolvable while `ResourceType::host::<Ctx>()` guarantees
/// a shared type identity so a handle handed to a guest is
/// method-callable through either import path. Each alias forwards to
/// the same `wit_shared_context::HostCtx` impl the owning-path
/// registration would call.
fn register_ctx_alias(linker: &mut Linker<WasmtimeHost>) -> wasmtime::Result<()> {
    register_ctx_at(linker, "fortunecookie:core/context@0.1.0")?;
    // FC-0009 authorize test guests import ctx methods and the ctx
    // resource-drop from a dedicated `fortunecookie:authorization/
    // authorize-ctx@0.1.0` interface: the exported `authorizer`
    // interface cannot itself declare or import ctx (wit-component
    // rejects a guest that imports from an exported interface, and
    // pulling `use fortunecookie:core/context.{ctx}` would close a
    // package cycle wit-parser rejects). Alias the same host-side
    // [`Ctx`] under that instance so the widened FC-0009 signature
    // `authorize: func(c: borrow<ctx>)` still links.
    register_ctx_at(linker, "fortunecookie:authorization/authorize-ctx@0.1.0")?;
    Ok(())
}

fn register_ctx_at(
    linker: &mut Linker<WasmtimeHost>,
    instance: &'static str,
) -> wasmtime::Result<()> {
    let mut inst = linker.instance(instance)?;
    inst.resource(
        "ctx",
        wasmtime::component::ResourceType::host::<Ctx>(),
        |mut store, rep| -> wasmtime::Result<()> {
            let resource = Resource::<Ctx>::new_own(rep);
            <WasmtimeHost as wit_shared_context::HostCtx>::drop(store.data_mut(), resource)
        },
    )?;
    inst.func_wrap(
        "[method]ctx.self-name",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this,): (Resource<Ctx>,)|
         -> wasmtime::Result<(String,)> {
            let r =
                <WasmtimeHost as wit_shared_context::HostCtx>::self_name(caller.data_mut(), this)?;
            Ok((r,))
        },
    )?;
    inst.func_wrap(
        "[method]ctx.cookie-id",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this,): (Resource<Ctx>,)|
         -> wasmtime::Result<(Vec<u8>,)> {
            let r =
                <WasmtimeHost as wit_shared_context::HostCtx>::cookie_id(caller.data_mut(), this)?;
            Ok((r,))
        },
    )?;
    inst.func_wrap(
        "[method]ctx.delegation-chain",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this,): (Resource<Ctx>,)|
         -> wasmtime::Result<(Vec<Vec<u8>>,)> {
            let r = <WasmtimeHost as wit_shared_context::HostCtx>::delegation_chain(
                caller.data_mut(),
                this,
            )?;
            Ok((r,))
        },
    )?;
    inst.func_wrap(
        "[method]ctx.now",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this,): (Resource<Ctx>,)|
         -> wasmtime::Result<(i64,)> {
            let r = <WasmtimeHost as wit_shared_context::HostCtx>::now(caller.data_mut(), this)?;
            Ok((r,))
        },
    )?;
    inst.func_wrap(
        "[method]ctx.get",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this, key): (Resource<Ctx>, String)|
         -> wasmtime::Result<(Option<wit_shared_types::AttributeValue>,)> {
            let r =
                <WasmtimeHost as wit_shared_context::HostCtx>::get(caller.data_mut(), this, key)?;
            Ok((r,))
        },
    )?;
    inst.func_wrap(
        "[method]ctx.all",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this,): (Resource<Ctx>,)|
         -> wasmtime::Result<(wit_shared_types::Attributes,)> {
            let r = <WasmtimeHost as wit_shared_context::HostCtx>::all(caller.data_mut(), this)?;
            Ok((r,))
        },
    )?;
    inst.func_wrap(
        "[method]ctx.config",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this, key): (Resource<Ctx>, String)|
         -> wasmtime::Result<(Option<wit_shared_types::AttributeValue>,)> {
            let r = <WasmtimeHost as wit_shared_context::HostCtx>::config(
                caller.data_mut(),
                this,
                key,
            )?;
            Ok((r,))
        },
    )?;
    inst.func_wrap(
        "[method]ctx.log",
        |mut caller: wasmtime::StoreContextMut<'_, WasmtimeHost>,
         (this, severity, message): (Resource<Ctx>, wit_shared_types::Severity, String)|
         -> wasmtime::Result<()> {
            <WasmtimeHost as wit_shared_context::HostCtx>::log(
                caller.data_mut(),
                this,
                severity,
                message,
            )
        },
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Value bridges — fc_context <-> generated wit types.
// ---------------------------------------------------------------------------

fn attribute_to_wit(v: fc_context::AttributeValue) -> wit_types::AttributeValue {
    match v {
        fc_context::AttributeValue::Boolean(b) => wit_types::AttributeValue::Boolean(b),
        fc_context::AttributeValue::Integer(i) => wit_types::AttributeValue::Integer(i),
        fc_context::AttributeValue::String(s) => wit_types::AttributeValue::String(s),
        fc_context::AttributeValue::Bytes(b) => wit_types::AttributeValue::Bytes(b),
        fc_context::AttributeValue::ListString(v) => wit_types::AttributeValue::ListString(v),
    }
}

fn config_value_to_wit(v: &fc_manifest::ConfigValue) -> Option<wit_types::AttributeValue> {
    // The manifest's [`fc_manifest::ConfigValue`] (a `MetadataValue`)
    // is a superset of [`wit_types::AttributeValue`]: it can hold
    // arbitrarily-nested arrays/maps, CBOR null, and 128-bit integers
    // that would overflow the s64 attribute-value slot. Cases that
    // cannot round-trip losslessly are surfaced to the guest as
    // `option::none`, matching the "config key is unset or
    // uninterpretable" semantics FC-0011 leaves to the runtime.
    match v {
        fc_manifest::MetadataValue::Bool(b) => Some(wit_types::AttributeValue::Boolean(*b)),
        fc_manifest::MetadataValue::Int(i) => i64::try_from(*i)
            .ok()
            .map(wit_types::AttributeValue::Integer),
        fc_manifest::MetadataValue::Text(s) => Some(wit_types::AttributeValue::String(s.clone())),
        fc_manifest::MetadataValue::Bytes(b) => Some(wit_types::AttributeValue::Bytes(b.clone())),
        fc_manifest::MetadataValue::Array(items) => {
            // Best-effort: only surface arrays whose entries are all
            // text — the FC-0011 `list-string` value type. Other
            // shapes are silently dropped for now.
            let mut strings = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    fc_manifest::MetadataValue::Text(s) => strings.push(s.clone()),
                    _ => return None,
                }
            }
            Some(wit_types::AttributeValue::ListString(strings))
        }
        fc_manifest::MetadataValue::Null | fc_manifest::MetadataValue::Map(_) => None,
    }
}

fn decision_from_wit(d: wit_types::Decision) -> Decision {
    match d {
        wit_types::Decision::Allow => Decision::Allow,
        wit_types::Decision::Deny(r) => Decision::Deny(DenyReason {
            code: r.code,
            message: r.message,
        }),
        wit_types::Decision::Abstain => Decision::Abstain,
        wit_types::Decision::Challenge(c) => Decision::Challenge(fc_context::ChallengeRequest {
            code: c.code,
            message: c.message,
            params: c
                .params
                .into_iter()
                .map(|a| fc_context::Attribute {
                    key: a.key,
                    value: wit_to_attribute(a.value),
                })
                .collect(),
        }),
    }
}

fn wit_to_attribute(v: wit_types::AttributeValue) -> fc_context::AttributeValue {
    match v {
        wit_types::AttributeValue::Boolean(b) => fc_context::AttributeValue::Boolean(b),
        wit_types::AttributeValue::Integer(i) => fc_context::AttributeValue::Integer(i),
        wit_types::AttributeValue::String(s) => fc_context::AttributeValue::String(s),
        wit_types::AttributeValue::Bytes(b) => fc_context::AttributeValue::Bytes(b),
        wit_types::AttributeValue::ListString(v) => fc_context::AttributeValue::ListString(v),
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
        let (mut store, pre, ctx_handle) = self.prepare_pre(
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

        // The FC-0004 baseline requires every Verify component to export
        // `fortunecookie:core/verify@0.1.0`. Failure to look up the
        // per-interface indices for `verify` is a hard error — unlike
        // the Phase 6 role exports below, `verify` is not optional.
        let indices = wit_verify_export::GuestIndices::new(&pre)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        let decision = guest
            .call_verify(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;

        Ok(decision_from_wit(decision))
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
        let (mut store, pre, ctx_handle) = self.prepare_pre(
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

        let indices = match wit_produce_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_produce(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        match call_result {
            Ok(attrs) => Ok(Some(attrs.into_iter().map(attribute_from_wit).collect())),
            Err(explanation) => Err(WasmtimeExecutorError::GuestExplanation(
                explanation_from_wit(explanation),
            )),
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
        let (mut store, pre, ctx_handle) = self.prepare_pre(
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

        let indices = match wit_explain_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_explain(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        match call_result {
            Ok(exp) => Ok(Some(explanation_from_wit(exp))),
            Err(exp) => Err(WasmtimeExecutorError::GuestExplanation(
                explanation_from_wit(exp),
            )),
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
        let (mut store, pre, ctx_handle) = self.prepare_pre(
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

        let indices = match wit_delegate_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_delegate(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        match call_result {
            Ok(dr) => Ok(Some(delegation_result_from_wit(dr)?)),
            Err(exp) => Err(WasmtimeExecutorError::GuestExplanation(
                explanation_from_wit(exp),
            )),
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
        let (mut store, pre, ctx_handle) = self.prepare_pre(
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

        let indices = match wit_authorizer_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_authorize(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        authorize_result_to_native(call_result).map(Some)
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
        let (mut store, pre, ctx_handle) = self.prepare_pre_minimal(envelope, "produce")?;

        // `GuestIndices::new` checks that the guest exports the
        // specific interface. An `Err` here means the guest did not
        // opt into the role, which is a first-class outcome (not a
        // failure).
        let indices = match wit_produce_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_produce(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        match call_result {
            Ok(attrs) => Ok(Some(attrs.into_iter().map(attribute_from_wit).collect())),
            Err(explanation) => Err(WasmtimeExecutorError::GuestExplanation(
                explanation_from_wit(explanation),
            )),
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
        let (mut store, pre, ctx_handle) = self.prepare_pre_minimal(envelope, "explain")?;

        let indices = match wit_explain_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_explain(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        match call_result {
            Ok(exp) => Ok(Some(explanation_from_wit(exp))),
            Err(exp) => Err(WasmtimeExecutorError::GuestExplanation(
                explanation_from_wit(exp),
            )),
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
        let (mut store, pre, ctx_handle) = self.prepare_pre_minimal(envelope, "delegate")?;

        let indices = match wit_delegate_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_delegate(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        match call_result {
            Ok(dr) => Ok(Some(delegation_result_from_wit(dr)?)),
            Err(exp) => Err(WasmtimeExecutorError::GuestExplanation(
                explanation_from_wit(exp),
            )),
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
        let (mut store, pre, ctx_handle) = self.prepare_pre_minimal(envelope, "authorize")?;

        let indices = match wit_authorizer_export::GuestIndices::new(&pre) {
            Ok(i) => i,
            Err(_) => return Ok(None),
        };
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let guest = indices
            .load(&mut store, &instance)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        let call_result = guest
            .call_authorize(&mut store, ctx_handle)
            .map_err(classify_wasmtime_error)?;
        authorize_result_to_native(call_result).map(Some)
    }

    /// Compile `bytes` into a component, set up a fresh Store with a
    /// fully-populated [`WasmtimeHost`], build the linker (FC-0004
    /// verifier world + WASI baseline), push the `ctx` resource, and
    /// return an [`InstancePre`] ready for a caller to check for
    /// specific per-interface exports and instantiate.
    ///
    /// Shared by [`Self::run_verify`] and the Phase 6 role-export
    /// methods below so the linker configuration lives in one place.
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
            Resource<Ctx>,
        ),
        WasmtimeExecutorError,
    > {
        let component = Component::new(&self.engine, bytes)
            .map_err(|e| WasmtimeExecutorError::ComponentParse(e.to_string()))?;

        // ADR-0029 §Slice-4b partial cutover — clone the per-
        // verification state the wasmos-native hosts need. Each of the
        // three stateless hosts (grants, registry, signatures) below is
        // constructed with the same data the bindgen path is about to
        // capture in `WasmtimeHost`. The two paths coexist for now:
        // bindgen registers via `Verifier::add_to_linker`, then the
        // wasmos-native install fns re-register the three interfaces
        // under the same names. `linker.allow_shadowing(true)` (set
        // below) lets the second registration win, so the runtime
        // routes those three interfaces through the fc-runtime-host
        // impls at guest-call time. Slice 4c retires the bindgen impls
        // (and their now-duplicative state on WasmtimeHost) once the
        // ctx-resource path also cuts over.
        let grants_for_wasmos = grants.clone();
        let signatures_for_wasmos = signatures.clone();
        let trusted_for_wasmos: std::collections::HashSet<usize> =
            trusted_signers.iter().copied().collect();
        let verified_for_wasmos: std::collections::HashSet<usize> =
            verified_signatures.iter().copied().collect();
        let external_aad_for_wasmos = external_aad.clone();

        let host = WasmtimeHost::new(
            cookie_id,
            delegation_chain,
            self.now,
            framing,
            signatures,
            trusted_signers,
            verified_signatures,
            external_aad,
            grants,
            Arc::clone(&self.broker_registry),
        );
        let mut store = Store::new(&self.engine, host);

        let mut linker: Linker<WasmtimeHost> = Linker::new(&self.engine);
        // The widened FC-0004 world declares `wasi:random/random` as a
        // baseline import; the bindgen-generated
        // `Verifier::add_to_linker` registers it via the delegating
        // `Host` impl below. `wasmtime_wasi::p2::add_to_linker_sync`
        // (called next) registers the same interface — the two hits
        // are semver-compatible from the linker's perspective, so we
        // opt into shadowing to let the second (broader) registration
        // win for the interfaces this crate does not itself declare.
        linker.allow_shadowing(true);
        // Link the FC-0004 world (types + context + `wasi:random`).
        // `Verifier` is the bindgen-generated struct for our
        // `verifier` world. `add_to_linker` only wires imports; the
        // exports are looked up per-interface below so a guest that
        // opts into a subset of role exports is not required to
        // implement every export the wide `verifier` world declares.
        Verifier::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        // Compatibility alias — the `wit/core/context.wit` shim now
        // re-exports `ctx` from `wit/types/context.wit` (see the
        // module-level comment on the bindgen `with` mapping). Guests
        // built against the shim path still import `[resource-drop]ctx`
        // and the ctx methods from `fortunecookie:core/context@0.1.0`;
        // bindgen only registers those under the owning
        // `fortunecookie:types/context@0.1.0` instance. Duplicate the
        // registration under the shim's path so guests that spell the
        // resource either way link cleanly. Both spellings point at the
        // same host `Ctx` (identity is carried by `ResourceType::host`),
        // so the two aliases share one table entry per handle.
        register_ctx_alias(&mut linker)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        // ADR-0029 §Slice-4b partial cutover — install the two
        // clean stateless FortuneCookie sibling-package hosts via the
        // wasmos-native path. Placed AFTER `Verifier::add_to_linker`
        // so `linker.allow_shadowing(true)` lets these registrations
        // override the bindgen-generated ones. The runtime therefore
        // routes `fortunecookie:broker/registry` and
        // `fortunecookie:evidence/signatures` through the fc-runtime-
        // host impls; the bindgen Host trait impls further down in
        // this file are now dead code for those two interfaces.
        //
        // `fortunecookie:authorization/grants` stays on the bindgen
        // path in this slice. The FC-0009 `constraint` variant uses
        // `tuple<string, X>` payloads on the wire; fc-runtime-host
        // (following the fc-broker-attenuation-host precedent)
        // represents each case as a named-field record because
        // `WitVariant` cannot classify a bare two-tuple case shape.
        // Installing GrantsHost here would surface a wasmtime
        // "type mismatch: expected tuple, found record" trap on any
        // guest that reads a grant. Retiring grants from bindgen!
        // requires either extending wasmos-runtime-api's WitVariant
        // classifier to synthesise tuple wire shapes for two-tuple
        // cases, or an FC-0009 WIT revision that aligns the wire form
        // to records (`record { key, value }`). Follow-on arc.
        use crate::wasmos_install::{
            install_registry_via_wasmos, install_signatures_via_wasmos,
        };
        // `grants_for_wasmos` is retained even though we don't install
        // it — Slice 4c uses the cloned data once the grants variant
        // shape is resolved. Silence the unused-var warning until then.
        let _ = grants_for_wasmos;
        install_registry_via_wasmos(
            &self.engine,
            &mut linker,
            &component,
            fc_runtime_host::RegistryHost::new(Arc::clone(&self.broker_registry)),
        )
        .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        install_signatures_via_wasmos(
            &self.engine,
            &mut linker,
            &component,
            fc_runtime_host::SignaturesHost::new(
                signatures_for_wasmos,
                verified_for_wasmos,
                trusted_for_wasmos,
                external_aad_for_wasmos,
            ),
        )
        .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        // Link the WASI baseline. Guests that never import any wasi
        // interface are unaffected; guests that do get a working
        // clocks + random implementation.
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        // Push a fresh ctx into the resource table and hand the guest
        // a borrowed handle for the duration of the call.
        let ctx = Ctx {
            component_name: component_name.into(),
            config,
        };
        let ctx_handle = store
            .data_mut()
            .table
            .push(ctx)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        let pre = linker
            .instantiate_pre(&component)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        Ok((store, pre, ctx_handle))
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
            Resource<Ctx>,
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

/// Lift a bindgen-generated [`wit_shared_types::Attribute`] back into
/// the Rust-native [`fc_context::Attribute`]. Symmetric to
/// [`attribute_to_wit`] up top, which lowers in the other direction.
fn attribute_from_wit(a: wit_shared_types::Attribute) -> Attribute {
    Attribute {
        key: a.key,
        value: attribute_value_from_wit(a.value),
    }
}

/// Lift a bindgen-generated `attribute-value` variant into the
/// Rust-native [`fc_context::AttributeValue`]. Mirror of the internal
/// [`wit_to_attribute`] helper (which uses the exports-scoped alias);
/// kept public within this crate so the Phase 6 role-export methods
/// can convert the values the guest returned.
fn attribute_value_from_wit(v: wit_shared_types::AttributeValue) -> AttributeValue {
    match v {
        wit_shared_types::AttributeValue::Boolean(b) => AttributeValue::Boolean(b),
        wit_shared_types::AttributeValue::Integer(i) => AttributeValue::Integer(i),
        wit_shared_types::AttributeValue::String(s) => AttributeValue::String(s),
        wit_shared_types::AttributeValue::Bytes(b) => AttributeValue::Bytes(b),
        wit_shared_types::AttributeValue::ListString(v) => AttributeValue::ListString(v),
    }
}

/// Lift a bindgen-generated [`wit_shared_types::Explanation`] back into
/// the Rust-native [`fc_context::Explanation`], recursively converting
/// each [`wit_shared_types::ExplanationDetail`].
fn explanation_from_wit(e: wit_shared_types::Explanation) -> Explanation {
    Explanation {
        summary: e.summary,
        details: e
            .details
            .into_iter()
            .map(explanation_detail_from_wit)
            .collect(),
    }
}

fn explanation_detail_from_wit(d: wit_shared_types::ExplanationDetail) -> ExplanationDetail {
    ExplanationDetail {
        component: d.component,
        severity: severity_from_wit(d.severity),
        message: d.message,
    }
}

fn severity_from_wit(s: wit_shared_types::Severity) -> Severity {
    match s {
        wit_shared_types::Severity::Info => Severity::Info,
        wit_shared_types::Severity::Warning => Severity::Warning,
        wit_shared_types::Severity::Error => Severity::Error,
    }
}

/// Lift the bindgen-generated `delegation-result` record into the
/// native [`fc_runtime::DelegationResult`]. Every field is projected
/// 1:1; the child variants (`principal`, `constraint`, `scope-hint`)
/// pass through their own `*_from_wit` helpers.
///
/// This runs on every guest that opts into the `delegate` role so its
/// output can land in [`fc_runtime::RuntimeResult::delegations`]
/// without callers needing to reach into this crate's bindgen tree.
///
/// # Errors
///
/// [`WasmtimeExecutorError::ComponentIdMismatch`] if any
/// `additional-components` entry is not exactly
/// [`COMPONENT_ID_LEN`] bytes long. Delegate guests speak SHA-256-shaped
/// ids (FC-0002 § Component id length); a shorter or longer id would
/// erase provenance.
fn delegation_result_from_wit(
    dr: WitDelegationResult,
) -> Result<DelegationResult, WasmtimeExecutorError> {
    let additional_components = dr
        .additional_components
        .into_iter()
        .map(|id| component_id_from_wit(id, "delegate.additional-components"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DelegationResult {
        permitted_signers: dr
            .permitted_signers
            .into_iter()
            .map(delegate_principal_from_wit)
            .collect(),
        permitted_constraint_additions: dr
            .permitted_constraint_additions
            .into_iter()
            .map(delegate_constraint_from_wit)
            .collect(),
        permitted_depth: dr.permitted_depth,
        permitted_scope_hints: dr
            .permitted_scope_hints
            .into_iter()
            .map(scope_hint_from_wit)
            .collect(),
        additional_components,
        config_overrides: dr
            .config_overrides
            .into_iter()
            .map(config_override_from_wit)
            .collect(),
        expires_at: dr.expires_at,
    })
}

fn delegate_principal_from_wit(p: wit_delegate_export::Principal) -> Principal {
    // The WIT `principal` variant still enumerates the four FC-0003
    // shapes because the guest ABI is frozen; map each arm to the
    // matching FC-0021 open-scheme constructor.
    match p {
        wit_delegate_export::Principal::DidWeb(s) => Principal::did_web(s),
        wit_delegate_export::Principal::DidKey(s) => Principal::did_key(s),
        wit_delegate_export::Principal::Spiffe(s) => Principal::spiffe(s),
        wit_delegate_export::Principal::Opaque(s) => Principal::opaque(s),
    }
}

fn delegate_constraint_from_wit(c: wit_delegate_export::Constraint) -> Constraint {
    match c {
        wit_delegate_export::Constraint::StringValue((k, v)) => Constraint::StringValue(k, v),
        wit_delegate_export::Constraint::BytesValue((k, v)) => Constraint::BytesValue(k, v),
        wit_delegate_export::Constraint::IntegerValue((k, v)) => Constraint::IntegerValue(k, v),
        wit_delegate_export::Constraint::BooleanValue((k, v)) => Constraint::BooleanValue(k, v),
        wit_delegate_export::Constraint::ListStringValue((k, v)) => {
            Constraint::ListStringValue(k, v)
        }
    }
}

fn scope_hint_from_wit(h: wit_delegate_export::ScopeHint) -> ScopeHint {
    match h {
        wit_delegate_export::ScopeHint::InGraph => ScopeHint::InGraph,
        wit_delegate_export::ScopeHint::SameHost => ScopeHint::SameHost,
        wit_delegate_export::ScopeHint::CrossHost => ScopeHint::CrossHost,
        wit_delegate_export::ScopeHint::Offline => ScopeHint::Offline,
    }
}

/// FC-0002 canonical component-id length in bytes.
///
/// Guests hand ids back as `list<u8>` (see the WIT layer, which cannot
/// declare a fixed-length byte sequence today). FC-0002 pins the
/// canonical shape at exactly 32 bytes — the SHA-256 of the
/// component's canonical envelope. [`component_id_from_wit`] enforces
/// the length; anything shorter or longer surfaces as a
/// [`WasmtimeExecutorError::ComponentIdMismatch`] rather than being
/// silently reshaped.
const COMPONENT_ID_LEN: usize = 32;

/// Lift a bindgen-generated `component-id` (a `list<u8>` alias) into
/// the runtime's fixed-size 32-byte SHA-256 form.
///
/// # Errors
///
/// [`WasmtimeExecutorError::ComponentIdMismatch`] if `id.len()` is not
/// exactly [`COMPONENT_ID_LEN`]. The `role` argument names the guest
/// export that produced the malformed id so the caller-facing error
/// message points at the exact contract violation. Previously this
/// helper silently truncated or zero-padded — a footgun documented in
/// wave 9 and closed here.
fn component_id_from_wit(
    id: Vec<u8>,
    role: &'static str,
) -> Result<[u8; 32], WasmtimeExecutorError> {
    if id.len() != COMPONENT_ID_LEN {
        return Err(WasmtimeExecutorError::ComponentIdMismatch {
            expected: COMPONENT_ID_LEN,
            actual: id.len(),
            role,
        });
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&id);
    Ok(out)
}

fn config_override_from_wit(co: wit_delegate_export::ConfigOverride) -> ConfigOverride {
    ConfigOverride {
        component: co.component,
        key: co.key,
        value: attribute_value_from_wit(co.value),
    }
}

/// Project a bindgen-generated `authorize-result` into either a native
/// [`Vec<RequestedGrant>`] (the `ok` branch) or a
/// [`WasmtimeExecutorError::GuestExplanation`] (the `deny` branch).
///
/// FC-0009 § Authorize dispatch treats `deny(explanation)` symmetrically
/// with the produce/explain/delegate `result::err` shape — it appends
/// to `RuntimeResult.explanations` without disturbing the aggregated
/// verify decision. This helper produces the same
/// [`WasmtimeExecutorError::GuestExplanation`] error variant so the
/// [`Self::execute`] pipeline can classify authorize failures
/// alongside the other Phase 6 roles.
fn authorize_result_to_native(
    r: wit_authorizer_export::AuthorizeResult,
) -> Result<Vec<RequestedGrant>, WasmtimeExecutorError> {
    match r {
        wit_authorizer_export::AuthorizeResult::Ok(grants) => grants
            .into_iter()
            .map(requested_grant_from_wit)
            .collect::<Result<Vec<_>, _>>(),
        wit_authorizer_export::AuthorizeResult::Deny(exp) => Err(
            WasmtimeExecutorError::GuestExplanation(explanation_from_wit(exp)),
        ),
    }
}

/// Lift a bindgen-generated [`wit_authorizer_export::RequestedGrant`]
/// into the crate-native [`fc_broker::RequestedGrant`] the runtime and
/// audit surfaces speak. Every field is projected 1:1; the child
/// records (`interface-id`, `constraint`) delegate to their own
/// `*_from_wit` helpers.
///
/// # Errors
///
/// [`WasmtimeExecutorError::ComponentIdMismatch`] if the `component-id`
/// field the guest returns is not exactly [`COMPONENT_ID_LEN`] bytes.
/// Mirrors the wave-10 guard the delegate export applies to
/// `additional-components`; the FC-0002 § Component id length invariant
/// is enforced identically on every path so silent truncation cannot
/// erase provenance.
fn requested_grant_from_wit(
    g: wit_authorizer_export::RequestedGrant,
) -> Result<RequestedGrant, WasmtimeExecutorError> {
    let component = component_id_from_wit(g.component_id, "authorize.component-id")?;
    Ok(RequestedGrant {
        component,
        interface: interface_id_from_wit(g.interface),
        resource: g.resource,
        operations: g.operations,
        constraints: g
            .constraints
            .into_iter()
            .map(authorize_constraint_from_wit)
            .collect(),
        expires_at: g.expires_at,
    })
}

fn interface_id_from_wit(iface: wit_authorizer_export::InterfaceId) -> InterfaceId {
    InterfaceId {
        namespace: iface.namespace,
        package: iface.package,
        interface: iface.interface,
        version: iface.version,
    }
}

fn authorize_constraint_from_wit(c: wit_authorizer_export::Constraint) -> Constraint {
    match c {
        wit_authorizer_export::Constraint::StringValue((k, v)) => Constraint::StringValue(k, v),
        wit_authorizer_export::Constraint::BytesValue((k, v)) => Constraint::BytesValue(k, v),
        wit_authorizer_export::Constraint::IntegerValue((k, v)) => Constraint::IntegerValue(k, v),
        wit_authorizer_export::Constraint::BooleanValue((k, v)) => Constraint::BooleanValue(k, v),
        wit_authorizer_export::Constraint::ListStringValue((k, v)) => {
            Constraint::ListStringValue(k, v)
        }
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

#[cfg(test)]
mod tests;
