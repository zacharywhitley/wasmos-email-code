//! Host-native test harness for `fc-opa-bridge`.
//!
//! Exposes a small API — [`Harness`], [`HostState`], and the
//! [`CtxState`] fixture — that integration tests in `tests/` compose
//! to drive a real Rego-embedded verify component through wasmtime.
//!
//! Pattern:
//! 1. Test constructs a [`CtxState`] with the attribute bag,
//!    cookie-id, self-name, now, and per-component config that the
//!    guest's embedded policy will observe.
//! 2. Test constructs a [`Harness`] via [`Harness::from_default_path`]
//!    (or [`Harness::from_path`] for a non-standard build location).
//! 3. Test calls [`Harness::verify`] with the [`CtxState`]; the
//!    harness allocates a ctx resource, invokes
//!    `fortunecookie:core/verify.verify(borrow<ctx>)`, and returns
//!    the guest's `Decision`.
//!
//! The pre-built wasm lives at
//! `../fc-opa-bridge/target/wasm32-unknown-unknown/release/fc_opa_bridge.wasm`.
//! [`Harness::from_default_path`] resolves it relative to
//! `CARGO_MANIFEST_DIR`; if missing it panics with instructions.
//!
//! Ctx design note: the FC-0004 ctx resource exposes `self-name`,
//! `cookie-id`, `delegation-chain`, `now`, `get`, `all`, `config`,
//! and `log`. This test double implements each with the minimum
//! semantics the embedded Rego policy needs — a hardcoded
//! name/id/chain/now, an in-memory attribute map for `get`/`all`,
//! an in-memory config map, and a log sink that stashes messages on
//! the host state for later assertion. See `fc-runtime-wasmtime` for
//! the production ctx implementation used at runtime — it is much
//! heavier because it also wires framing attributes, evidence,
//! grants, and broker reflection.

use std::collections::BTreeMap;
use std::path::PathBuf;

use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, Store};

// Bindgen for the fc-opa-bridge world. Wrapped in a submodule so
// the generated symbols namespace cleanly and don't collide with
// items this crate defines.
mod bindings {
    // The `with:` map aliases the `ctx` resource — declared on the
    // owning interface `fortunecookie:types/context@0.1.0` — to the
    // host-side [`super::CtxState`] type. The `imports: { default:
    // trappable }` flag makes host trait signatures return
    // `wasmtime::Result<T>` so a bad resource handle traps rather
    // than panicking inside the linker.
    wasmtime::component::bindgen!({
        world: "fc-opa-bridge",
        path: "../fc-opa-bridge/wit",
        with: {
            "fortunecookie:types/context@0.1.0.ctx": super::CtxState,
        },
        imports: { default: trappable },
    });
}

pub use bindings::fortunecookie::types::types::{
    Attribute, AttributeValue, Attributes, Severity,
};
pub use bindings::exports::fortunecookie::core::verify::Decision;
pub use bindings::fortunecookie::authorization::grants::{Constraint, InterfaceId};
pub use bindings::fortunecookie::core::types::DenyReason;
pub use bindings::FcOpaBridge;

// Shorthand re-imports so this module's Host impls and fixture
// conversion helpers don't have to repeat the deep bindgen paths.
use bindings::fortunecookie::authorization::grants as wit_grants;
use bindings::fortunecookie::evidence::signatures as wit_signatures;

/// Default relative path from this crate's manifest dir to the
/// pre-built fc-opa-bridge wasm. Callers who build to a
/// non-standard location construct a [`Harness`] via
/// [`Harness::from_path`] instead.
const DEFAULT_WASM_PATH: &str =
    "../fc-opa-bridge/target/wasm32-unknown-unknown/release/fc_opa_bridge.wasm";

/// Host-side state backing one ctx resource handle. Owns the
/// attribute bag, per-component config, cookie id, self name, now,
/// and a log sink the tests inspect after `verify` returns.
///
/// Constructed by tests via [`CtxState::builder`] or the direct
/// public fields.
#[derive(Debug, Clone)]
pub struct CtxState {
    pub self_name: String,
    pub cookie_id: Vec<u8>,
    /// Ancestry chain root-first, excluding the current cookie. Empty
    /// by default so the standard fixture models a root cookie; set
    /// via [`CtxState::with_delegation_chain`] to stage a delegate.
    pub delegation_chain: Vec<Vec<u8>>,
    pub now: i64,
    pub attributes: BTreeMap<String, AttributeValue>,
    pub config: BTreeMap<String, AttributeValue>,
    pub logs: Vec<(Severity, String)>,
}

impl Default for CtxState {
    fn default() -> Self {
        Self {
            self_name: "fc-opa-bridge-tests".to_string(),
            // A stable fixture cookie-id: 32 bytes of 0xAB. Rego
            // policies rendering the id see the same hex every run
            // so assertions on projected input are deterministic.
            cookie_id: vec![0xAB; 32],
            // Root-cookie fixture: no ancestors. Tests that want to
            // exercise the delegation-chain projection populate this
            // via [`CtxState::with_delegation_chain`].
            delegation_chain: Vec::new(),
            // 2026-01-01T00:00:00Z — well past any plausible
            // not-before / issued timestamp a test might set.
            now: 1_767_225_600,
            attributes: BTreeMap::new(),
            config: BTreeMap::new(),
            logs: Vec::new(),
        }
    }
}

impl CtxState {
    /// Fresh ctx state with default self-name / cookie-id / now
    /// and empty attributes, config, log.
    pub fn new() -> Self {
        Self::default()
    }

    /// Chainable builder-style setter for an attribute.
    pub fn with_attribute(mut self, key: impl Into<String>, value: AttributeValue) -> Self {
        self.attributes.insert(key.into(), value);
        self
    }

    /// Chainable builder-style setter for a config key.
    pub fn with_config(mut self, key: impl Into<String>, value: AttributeValue) -> Self {
        self.config.insert(key.into(), value);
        self
    }

    /// Chainable builder-style setter for the delegation chain. Each
    /// entry is a cookie-id (raw bytes) in root-first order and MUST
    /// exclude the current cookie, matching the semantics of
    /// `Verification::delegation_chain` in fc-verify.
    pub fn with_delegation_chain(mut self, chain: Vec<Vec<u8>>) -> Self {
        self.delegation_chain = chain;
        self
    }
}

/// Host state the test harness threads through the wasmtime store.
/// Owns a `ResourceTable` for the single ctx resource this harness
/// allocates per `verify` call plus two vectors of fixtures the
/// widened `fortunecookie:evidence/signatures` and
/// `fortunecookie:authorization/grants` host imports read from.
///
/// The bindgen `with:` mapping named `CtxState` as the host type
/// for the ctx resource, so `HostCtx` methods below receive
/// `Resource<CtxState>` handles the table resolves.
///
/// Tests that only need the ctx-carried scenarios call
/// [`Harness::verify`] which supplies a default (empty-vector)
/// `HostState`; tests that need to exercise the widening-witness
/// allow rules (`count(input.grants) > 0` /
/// `count(input.signatures) > 0`) populate the vectors and call
/// [`Harness::verify_with_host`].
pub struct HostState {
    table: ResourceTable,
    /// Signature-table fixtures. Position in the vector IS the
    /// `SignatureId.index` the guest sees — `signatures.list()`
    /// returns `0..signatures.len()` in order, and
    /// `signatures.info(id)` / `is-trusted(id)` / `is-verified(id)`
    /// index into this vector.
    pub signatures: Vec<SignatureFixture>,
    /// Effective-grant fixtures. `grants.list()` returns them in
    /// insertion order; `grants.grant_for(iface)` returns the first
    /// entry whose canonical interface id matches.
    pub grants: Vec<EffectiveGrantFixture>,
}

impl HostState {
    pub fn new() -> Self {
        Self {
            table: ResourceTable::new(),
            signatures: Vec::new(),
            grants: Vec::new(),
        }
    }
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
    }
}

/// Fixture staged on [`HostState::signatures`] to model one entry in
/// the artifact's signature table. The fc-opa-bridge guest reads it
/// back through the widened `fortunecookie:evidence/signatures`
/// interface as it builds `input.signatures[]` in `project_signatures`.
///
/// Only the four accessors the bridge actually calls are modelled —
/// `info(id)`, `is-trusted(id)`, and `is-verified(id)`. The other WIT
/// accessors (`get-signature`, `get-protected-header`, `get-evidence`,
/// …) stay `unreachable!()` in the Host impl because the reference
/// policy never reaches them.
#[derive(Debug, Clone)]
pub struct SignatureFixture {
    /// FC-0003 principal in text form (e.g. `"did:web:issuer.example"`
    /// or `"opaque:test"`). Surfaced verbatim through
    /// `signatures.info(id).signer`.
    pub signer: String,
    /// COSE algorithm name (e.g. `"EdDSA"`, `"ES256"`). Surfaced
    /// verbatim through `signatures.info(id).algorithm`.
    pub algorithm: String,
    /// Key identifier from the protected header. Wrapped in
    /// `Some(...)` when the fixture becomes a `SignatureInfo`.
    pub kid: Vec<u8>,
    /// POSIX issued-at time. Wrapped in `Some(...)` when the
    /// fixture becomes a `SignatureInfo`.
    pub issued_at: i64,
    /// Answer to `signatures.is-trusted(id)` — whether the signer
    /// matched the verifier's trust list per FC-0006 Stage 1.
    pub trusted: bool,
    /// Answer to `signatures.is-verified(id)` — whether the entry
    /// cryptographically verified. Always a subset of `trusted`;
    /// tests may set `verified=true` only when `trusted=true`.
    pub verified: bool,
}

/// Fixture staged on [`HostState::grants`] to model one effective
/// grant. The fc-opa-bridge guest reads it back through
/// `fortunecookie:authorization/grants.list()` (and
/// `grant-for(iface)` by interface identity) as it builds
/// `input.grants[]` in `project_grants`.
///
/// The bridge's projection reads `interface`, `resource`,
/// `operations`, `constraints`, and `expires_at`. The nested WIT
/// `provenance` record is not projected, so the fixture omits it and
/// the Host impl synthesises a zero-valued placeholder when lifting
/// the fixture into the WIT `EffectiveGrant` the linker returns.
#[derive(Debug, Clone)]
pub struct EffectiveGrantFixture {
    /// Canonical WIT identity of the granted interface. Surfaced
    /// through `grants.list()[i].interface`; the bridge renders it as
    /// `namespace:package/interface@version` for `input.grants[i].
    /// interface`.
    pub interface: InterfaceId,
    /// Resource scope, if any (broker-specific opaque string).
    /// Surfaced through `grants.list()[i].resource`.
    pub resource: Option<String>,
    /// Granted operation names. Surfaced through
    /// `grants.list()[i].operations`.
    pub operations: Vec<String>,
    /// Typed key/value constraints attached to the grant.
    /// Surfaced through `grants.list()[i].constraints`; each
    /// [`Constraint`] variant lifts into the matching FC-0028
    /// `{kind, key, value}` JSON shape.
    pub constraints: Vec<Constraint>,
    /// Optional POSIX expiry. Surfaced through
    /// `grants.list()[i].expires_at`.
    pub expires_at: Option<i64>,
}

// ─── Host import implementations ────────────────────────────────────────────

// Marker impls for the three pure-type interfaces the world
// imports. Bindgen emits empty `Host` traits for them and the
// linker still needs them implemented before `add_to_linker`
// succeeds.
impl bindings::fortunecookie::core::types::Host for HostState {}
impl bindings::fortunecookie::core::context::Host for HostState {}
impl bindings::fortunecookie::types::types::Host for HostState {}

// The one interface with runtime methods: the shared ctx
// resource. `Host` is the parent trait (per-interface hook set —
// empty here) and `HostCtx` carries the six per-resource methods.
impl bindings::fortunecookie::types::context::Host for HostState {}

// FC-0028 §Input projection widening added evidence/authorization/
// broker imports to the bridge's world. The signatures and grants
// impls below source their return values from `HostState::signatures`
// and `HostState::grants` — empty by default (so the deny-by-default
// and allow-via-metadata scenarios keep exercising the branches they
// used to) and populated by tests that want to prove the
// widening-witness allow rules (`count(input.grants) > 0` /
// `count(input.signatures) > 0`). The remaining accessors the bridge
// policy never reads stay `unreachable!()` so a future regression that
// starts calling them surfaces loudly.
impl wit_signatures::Host for HostState {
    fn list(&mut self) -> wasmtime::Result<Vec<wit_signatures::SignatureId>> {
        Ok((0..self.signatures.len() as u32)
            .map(|index| wit_signatures::SignatureId { index })
            .collect())
    }
    fn info(
        &mut self,
        id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<wit_signatures::SignatureInfo> {
        let f = &self.signatures[id.index as usize];
        Ok(wit_signatures::SignatureInfo {
            signer: f.signer.clone(),
            algorithm: f.algorithm.clone(),
            kid: Some(f.kid.clone()),
            issued_at: Some(f.issued_at),
        })
    }
    fn get_signature(
        &mut self,
        _id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<Vec<u8>> {
        unreachable!(
            "test double: bridge does not call signatures::get-signature; \
             SignatureFixture omits raw signature bytes"
        )
    }
    fn get_protected_header(
        &mut self,
        _id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<Vec<u8>> {
        unreachable!(
            "test double: bridge does not call signatures::get-protected-header"
        )
    }
    fn get_signed_payload(&mut self) -> wasmtime::Result<Vec<u8>> {
        Ok(vec![])
    }
    fn get_signed_digest(&mut self, _algorithm: String) -> wasmtime::Result<Vec<u8>> {
        Ok(vec![])
    }
    fn get_evidence(
        &mut self,
        _id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<Vec<wit_signatures::EvidenceEntry>> {
        unreachable!(
            "test double: bridge does not call signatures::get-evidence"
        )
    }
    fn get_external_aad(&mut self) -> wasmtime::Result<Vec<u8>> {
        Ok(vec![])
    }
    fn is_trusted(
        &mut self,
        id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<bool> {
        Ok(self.signatures[id.index as usize].trusted)
    }
    fn is_verified(
        &mut self,
        id: wit_signatures::SignatureId,
    ) -> wasmtime::Result<bool> {
        Ok(self.signatures[id.index as usize].verified)
    }
}

impl wit_grants::Host for HostState {
    fn list(&mut self) -> wasmtime::Result<Vec<wit_grants::EffectiveGrant>> {
        Ok(self.grants.iter().map(fixture_to_effective_grant).collect())
    }
    fn grant_for(
        &mut self,
        iface: wit_grants::InterfaceId,
    ) -> wasmtime::Result<Option<wit_grants::EffectiveGrant>> {
        Ok(self
            .grants
            .iter()
            .find(|g| interface_id_eq(&g.interface, &iface))
            .map(fixture_to_effective_grant))
    }
}

/// Lift an [`EffectiveGrantFixture`] into the WIT `EffectiveGrant` the
/// linker returns to the guest. Synthesises a zero-valued
/// `GrantProvenance` — the bridge's `project_grants` never reads the
/// nested `provenance` record, so a placeholder is sufficient for the
/// widening-witness scenarios and keeps `EffectiveGrantFixture` free
/// of test-irrelevant provenance boilerplate.
fn fixture_to_effective_grant(f: &EffectiveGrantFixture) -> wit_grants::EffectiveGrant {
    wit_grants::EffectiveGrant {
        interface: f.interface.clone(),
        resource: f.resource.clone(),
        operations: f.operations.clone(),
        constraints: f.constraints.clone(),
        expires_at: f.expires_at,
        provenance: wit_grants::GrantProvenance {
            cookie_id: Vec::new(),
            signers: Vec::new(),
            delegation_chain: None,
            issued_at: 0,
        },
    }
}

fn interface_id_eq(a: &InterfaceId, b: &InterfaceId) -> bool {
    a.namespace == b.namespace
        && a.package == b.package
        && a.interface == b.interface
        && a.version == b.version
}

impl bindings::fortunecookie::broker::registry::Host for HostState {
    fn list_interfaces(
        &mut self,
    ) -> wasmtime::Result<Vec<bindings::fortunecookie::broker::registry::InterfaceId>> {
        Ok(vec![])
    }
    fn has(
        &mut self,
        _iface: bindings::fortunecookie::broker::registry::InterfaceId,
    ) -> wasmtime::Result<bool> {
        Ok(false)
    }
}

impl bindings::fortunecookie::types::context::HostCtx for HostState {
    fn self_name(&mut self, this: Resource<CtxState>) -> wasmtime::Result<String> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.self_name.clone())
    }

    fn cookie_id(&mut self, this: Resource<CtxState>) -> wasmtime::Result<Vec<u8>> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.cookie_id.clone())
    }

    fn delegation_chain(
        &mut self,
        this: Resource<CtxState>,
    ) -> wasmtime::Result<Vec<Vec<u8>>> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.delegation_chain.clone())
    }

    fn now(&mut self, this: Resource<CtxState>) -> wasmtime::Result<i64> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.now)
    }

    fn get(
        &mut self,
        this: Resource<CtxState>,
        key: String,
    ) -> wasmtime::Result<Option<AttributeValue>> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.attributes.get(&key).cloned())
    }

    fn all(&mut self, this: Resource<CtxState>) -> wasmtime::Result<Attributes> {
        let ctx = self.table.get(&this)?;
        let mut entries: Vec<Attribute> = ctx
            .attributes
            .iter()
            .map(|(k, v)| Attribute { key: k.clone(), value: v.clone() })
            .collect();
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(Attributes { entries })
    }

    fn config(
        &mut self,
        this: Resource<CtxState>,
        key: String,
    ) -> wasmtime::Result<Option<AttributeValue>> {
        let ctx = self.table.get(&this)?;
        Ok(ctx.config.get(&key).cloned())
    }

    fn log(
        &mut self,
        this: Resource<CtxState>,
        severity: Severity,
        message: String,
    ) -> wasmtime::Result<()> {
        let ctx = self.table.get_mut(&this)?;
        ctx.logs.push((severity, message));
        Ok(())
    }

    fn drop(&mut self, this: Resource<CtxState>) -> wasmtime::Result<()> {
        let _ = self.table.delete(this)?;
        Ok(())
    }
}

// ─── The harness ────────────────────────────────────────────────────────────

/// End-to-end wasm harness. Load once, verify many times.
pub struct Harness {
    engine: Engine,
    component: Component,
    linker: Linker<HostState>,
}

impl Harness {
    /// Resolve the wasm from `CARGO_MANIFEST_DIR/DEFAULT_WASM_PATH`.
    /// Panics with instructions if the file does not exist.
    pub fn from_default_path() -> Self {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let path = PathBuf::from(manifest_dir).join(DEFAULT_WASM_PATH);
        if !path.exists() {
            panic!(
                "fc-opa-bridge wasm not found at `{}`. \
                 Build it first:\n  \
                 cd {}/../fc-opa-bridge && cargo component build --release\n\
                 or set an alternate path via Harness::from_path.",
                path.display(),
                manifest_dir,
            );
        }
        Self::from_path(&path)
    }

    /// Load the wasm from an explicit path.
    pub fn from_path(path: &std::path::Path) -> Self {
        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine = Engine::new(&config).expect("wasmtime engine");
        let component = Component::from_file(&engine, path)
            .unwrap_or_else(|e| panic!("load component from {}: {}", path.display(), e));

        let mut linker: Linker<HostState> = Linker::new(&engine);
        // HasSelf<_> tells the linker that the store's state IS the
        // host data — the closure's return type is `&mut HostState`
        // (a reborrow of the store state). Same pattern used by
        // `fc-admission-component-tests` and `fc-runtime-wasmtime`.
        bindings::FcOpaBridge::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |s: &mut HostState| s,
        )
        .expect("wire host imports into linker");

        Self { engine, component, linker }
    }

    /// Instantiate + invoke `verify` with the given ctx state and a
    /// default (empty-vector) [`HostState`]. Returns the guest's
    /// `Decision`. Use this for scenarios that only exercise ctx-
    /// carried inputs (attributes, delegation chain).
    pub fn verify(&self, ctx: CtxState) -> Decision {
        self.verify_with_host(ctx, HostState::new())
    }

    /// Instantiate + invoke `verify` with the given ctx state and an
    /// explicit [`HostState`] the test has pre-populated with
    /// signature / grant fixtures. Use this for the widening-witness
    /// scenarios (`count(input.signatures) > 0` /
    /// `count(input.grants) > 0`).
    pub fn verify_with_host(&self, ctx: CtxState, mut host: HostState) -> Decision {
        let ctx_handle: Resource<CtxState> =
            host.table.push(ctx).expect("push ctx into resource table");

        let mut store = Store::new(&self.engine, host);
        let inst = bindings::FcOpaBridge::instantiate(&mut store, &self.component, &self.linker)
            .expect("instantiate fc-opa-bridge world");

        // The guest takes `borrow<ctx>`; the bindgen call surface
        // accepts the owning `Resource<CtxState>` we just pushed,
        // and wasmtime handles the borrow lift.
        inst.fortunecookie_core_verify()
            .call_verify(&mut store, ctx_handle)
            .expect("verify call")
    }
}
