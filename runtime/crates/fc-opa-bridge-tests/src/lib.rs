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
pub use bindings::fortunecookie::core::types::DenyReason;
pub use bindings::FcOpaBridge;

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
/// Owns a `ResourceTable` and a slot for the single ctx resource
/// this harness allocates per `verify` call — the ctx state lives
/// inside the table, keyed by the returned [`Resource<CtxState>`].
///
/// The bindgen `with:` mapping named `CtxState` as the host type
/// for the ctx resource, so `HostCtx` methods below receive
/// `Resource<CtxState>` handles the table resolves.
pub struct HostState {
    table: ResourceTable,
}

impl HostState {
    pub fn new() -> Self {
        Self { table: ResourceTable::new() }
    }
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
    }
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
// broker imports to the bridge's world. The test double returns
// empty lists so the deny-by-default and allow-via-metadata
// scenarios still exercise the intended policy branches. Any test
// that wants to prove the widening-witness allow rules (`count(
// input.grants) > 0` / `count(input.signatures) > 0`) would need a
// richer double — deferred; the current three scenarios cover the
// mechanics without needing populated evidence.
impl bindings::fortunecookie::evidence::signatures::Host for HostState {
    fn list(
        &mut self,
    ) -> wasmtime::Result<Vec<bindings::fortunecookie::evidence::signatures::SignatureId>> {
        Ok(vec![])
    }
    fn info(
        &mut self,
        _id: bindings::fortunecookie::evidence::signatures::SignatureId,
    ) -> wasmtime::Result<bindings::fortunecookie::evidence::signatures::SignatureInfo> {
        unreachable!("test double returns empty list from signatures::list; info is unreachable")
    }
    fn get_signature(
        &mut self,
        _id: bindings::fortunecookie::evidence::signatures::SignatureId,
    ) -> wasmtime::Result<Vec<u8>> {
        unreachable!("test double: no signatures registered")
    }
    fn get_protected_header(
        &mut self,
        _id: bindings::fortunecookie::evidence::signatures::SignatureId,
    ) -> wasmtime::Result<Vec<u8>> {
        unreachable!("test double: no signatures registered")
    }
    fn get_signed_payload(&mut self) -> wasmtime::Result<Vec<u8>> {
        Ok(vec![])
    }
    fn get_signed_digest(&mut self, _algorithm: String) -> wasmtime::Result<Vec<u8>> {
        Ok(vec![])
    }
    fn get_evidence(
        &mut self,
        _id: bindings::fortunecookie::evidence::signatures::SignatureId,
    ) -> wasmtime::Result<Vec<bindings::fortunecookie::evidence::signatures::EvidenceEntry>> {
        unreachable!("test double: no signatures registered")
    }
    fn get_external_aad(&mut self) -> wasmtime::Result<Vec<u8>> {
        Ok(vec![])
    }
    fn is_trusted(
        &mut self,
        _id: bindings::fortunecookie::evidence::signatures::SignatureId,
    ) -> wasmtime::Result<bool> {
        unreachable!("test double: no signatures registered")
    }
    fn is_verified(
        &mut self,
        _id: bindings::fortunecookie::evidence::signatures::SignatureId,
    ) -> wasmtime::Result<bool> {
        unreachable!("test double: no signatures registered")
    }
}

impl bindings::fortunecookie::authorization::grants::Host for HostState {
    fn list(
        &mut self,
    ) -> wasmtime::Result<Vec<bindings::fortunecookie::authorization::grants::EffectiveGrant>> {
        Ok(vec![])
    }
    fn grant_for(
        &mut self,
        _iface: bindings::fortunecookie::authorization::grants::InterfaceId,
    ) -> wasmtime::Result<Option<bindings::fortunecookie::authorization::grants::EffectiveGrant>>
    {
        Ok(None)
    }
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

    /// Instantiate + invoke `verify` with the given ctx state.
    /// Returns the guest's `Decision`.
    pub fn verify(&self, ctx: CtxState) -> Decision {
        let mut host = HostState::new();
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
