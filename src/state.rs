//! Public state types + bootstrap/caps/grants/runtime-info Host trait
//! impls for both `HostState` (outer store) and `GuestStoreState`
//! (nested inner store).
//!
//! Contents:
//!
//! - The plain Rust storage types the outer + inner state carry:
//!   [`BootstrapCtx`], [`BootstrapArtifact`], [`CapsCtx`], [`GrantsCtx`],
//!   [`InterfaceId`], [`Constraint`], [`EffectiveGrant`]. Each mirrors
//!   the corresponding WIT record on `host:bootstrap`, `host:caps`, or
//!   `host:grants@0.1.0` — plain Rust in storage so the shape stays
//!   independent of bindgen's output; a small conversion layer
//!   ([`grant_to_wit`] et al.) crosses the boundary at query time.
//!
//! - `Default` / `WasiView` impls for `HostState`, plus its
//!   `wasmcm_cm_host::CoreEngineView` — the small ambient wiring
//!   every embedder needs before the Host trait impls in the
//!   sibling modules can even see the store.
//!
//! - Every Host trait impl for the always-on bootstrap-infra surface
//!   (`host:bootstrap`, `host:caps`, `host:grants`,
//!   `host:wasmtime/types`, `host:wasmtime/runtime-info`), dispatched
//!   onto both `HostState` and `GuestStoreState`. The two-lane
//!   registration story lets a target loaded through the outer host
//!   linker OR a nested `ComponentLinker` (built inside
//!   `HostComponentLinker::new`) resolve those imports without the
//!   CP-routed path falling back.
//!
//! - The `WASMTIME_VERSION` / `WIT_VERSION` / `WIT_VERSION_LATEST` /
//!   `EMBEDDER_NAME` constants the `runtime-info` impls report.
//!
//! Note: the `pub mod latest { wasmtime::component::bindgen!(...) }`
//! block for the `@0.11.0` LTS surface stays in the crate-root
//! `lib.rs` — every external consumer reaches those bindings through
//! `crate::latest::...` and moving the definition here would rename
//! the path.

use crate::host::wasmtime as w;
use crate::{host, GuestStoreState, HostState};

/// State backing the `host:bootstrap` interface. Zero-value default:
/// no artifacts, no args.
#[derive(Default, Debug, Clone)]
pub struct BootstrapCtx {
    /// Artifact table — name → (role + digest + bytes).
    pub artifacts: std::collections::BTreeMap<String, BootstrapArtifact>,
    /// argv-analogue.
    pub args: Vec<String>,
}

/// One entry in [`BootstrapCtx::artifacts`].
#[derive(Debug, Clone)]
pub struct BootstrapArtifact {
    pub role: String,
    pub digest: String,
    pub bytes: Vec<u8>,
}

/// State backing the `host:caps` interface. Contains cap names —
/// convention matches the `caps::*` module (`"wasi-p2"`, `"gc"`,
/// `"component"`, etc.). The embedder is trusted to keep this in sync
/// with what they actually registered on the linker; the interface
/// only REPORTS grants, it doesn't enforce them.
#[derive(Default, Debug, Clone)]
pub struct CapsCtx {
    pub granted: std::collections::BTreeSet<String>,
}

/// State backing the `host:grants` interface. Holds the structured
/// per-interface capability grants an admission decision materialised
/// before this instance was instantiated. Populated by the embedder
/// (typically wiring the output of an admission controller into this
/// vector) via [`HostState::with_grants`] or the setters. Default is
/// empty.
///
/// Grants here are admission-system-agnostic — the `provenance` field
/// carries opaque bytes so a FortuneCookie admission controller,
/// another RFC-shaped one, or an ad-hoc embedder policy all populate
/// the same interface.
#[derive(Default, Debug, Clone)]
pub struct GrantsCtx {
    pub grants: Vec<EffectiveGrant>,
}

/// Canonical WIT identity of an interface. Mirrors the WIT record
/// `interface-id` in `host:grants@0.1.0`.
///
/// Renders as `namespace:package/interface@version` via
/// [`Self::canonical`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InterfaceId {
    pub namespace: String,
    pub package: String,
    pub interface: String,
    pub version: String,
}

impl InterfaceId {
    pub fn canonical(&self) -> String {
        format!(
            "{}:{}/{}@{}",
            self.namespace, self.package, self.interface, self.version
        )
    }
}

/// Typed key/value narrowing constraint attached to a grant. Mirrors
/// the WIT variant `constraint` in `host:grants@0.1.0`.
///
/// Each variant carries `(key, value)` as a tuple, matching the WIT
/// `tuple<string, X>` payload of the corresponding case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Constraint {
    StringValue(String, String),
    BytesValue(String, Vec<u8>),
    IntegerValue(String, i64),
    BooleanValue(String, bool),
    ListStringValue(String, Vec<String>),
}

/// One materialised per-interface grant. Mirrors the WIT record
/// `effective-grant` in `host:grants@0.1.0`.
///
/// `provenance` is intentionally opaque bytes — the admission system
/// that produced this grant chose the encoding. FortuneCookie writes
/// FC-0014 canonical CBOR carrying cookie-id + signers +
/// delegation-chain; other admission systems write their own format;
/// embedders staging grants by hand may leave it `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveGrant {
    pub interface: InterfaceId,
    pub resource: Option<String>,
    pub operations: Vec<String>,
    pub constraints: Vec<Constraint>,
    pub expires_at: Option<i64>,
    pub provenance: Option<Vec<u8>>,
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
    }
}

impl wasmtime_wasi::WasiView for HostState {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.wasi_table,
        }
    }
}

impl wasmcm_cm_host::CoreEngineView for HostState {
    fn engine(&self) -> &wasmtime::Engine {
        self.wasmcm_engine
            .as_ref()
            .expect("HostState::wasmcm_engine unset — call HostState::with_engine(engine) before wiring wasmcm-host caps")
    }

    fn table(&mut self) -> &mut wasmtime::component::ResourceTable {
        &mut self.wasmcm_table
    }

    fn dispatcher_registry(&self) -> Option<wasmcm_cm_host::DispatcherRegistry> {
        self.wasmcm_dispatchers.clone()
    }

    fn runtime_guest(&self) -> Option<wasmcm_cm_host::component_runtime::RuntimeGuest> {
        self.wasmcm_runtime_guest.clone()
    }
}

// ---------------------------------------------------------------------------
// Trait impls
// ---------------------------------------------------------------------------

impl w::types::Host for HostState {}

/// Native wasmtime crate version this build is linked against.
/// Reported by `runtime-info.wasmtime-version`.
///
/// **Sync with Cargo.toml on every wasmtime dep bump.** The wasmtime
/// crate doesn't expose a `pub const VERSION` we can lift, and
/// `CARGO_PKG_VERSION` only tells us our OWN version — the wasmtime
/// version has to be tracked by hand.
pub(crate) const WASMTIME_VERSION: &str = "46.0.1";

/// The `host:wasmtime` WIT surface version this crate serves.
/// Reported by `runtime-info.wit-version`. Matches the
/// `package host:wasmtime@X.Y.Z;` line on every WIT file.
pub(crate) const WIT_VERSION: &str = "0.10.0";

impl w::runtime_info::Host for HostState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION.to_string()
    }
}

/// The `host:wasmtime` WIT surface version served by the LATEST
/// bindings block. `runtime-info.wit-version` reports this string
/// when the guest imported `@0.11.0`. Stays in step with the
/// `package host:wasmtime@X.Y.Z;` line in `wit-latest/`.
pub(crate) const WIT_VERSION_LATEST: &str = "0.11.0";

/// Human-readable embedder name reported by
/// `runtime-info.embedder-name` (added at 0.11.0). Kept generic on
/// purpose — an actual downstream would set this via a build-time
/// env var or an explicit setter on HostState.
pub(crate) const EMBEDDER_NAME: &str = concat!("wasmos-runtime/", env!("CARGO_PKG_VERSION"));

impl crate::latest::host::wasmtime::runtime_info::Host for HostState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION_LATEST.to_string()
    }
    fn embedder_name(&mut self) -> String {
        EMBEDDER_NAME.to_string()
    }
}

impl host::bootstrap::bootstrap::Host for HostState {
    fn list_artifacts(&mut self) -> Vec<host::bootstrap::bootstrap::ArtifactDescriptor> {
        self.bootstrap
            .artifacts
            .iter()
            .map(
                |(name, art)| host::bootstrap::bootstrap::ArtifactDescriptor {
                    name: name.clone(),
                    role: art.role.clone(),
                    digest: art.digest.clone(),
                    size: art.bytes.len() as u64,
                },
            )
            .collect()
    }

    fn get_artifact(&mut self, name: String) -> Result<Vec<u8>, String> {
        self.bootstrap
            .artifacts
            .get(&name)
            .map(|a| a.bytes.clone())
            .ok_or_else(|| format!("no artifact named {name:?}"))
    }

    fn args(&mut self) -> Vec<String> {
        self.bootstrap.args.clone()
    }
}

impl host::caps::caps::Host for HostState {
    fn granted(&mut self) -> Vec<String> {
        self.caps.granted.iter().cloned().collect()
    }

    fn has(&mut self, name: String) -> bool {
        self.caps.granted.contains(&name)
    }

    fn require(&mut self, name: String) -> Result<(), String> {
        if self.caps.granted.contains(&name) {
            Ok(())
        } else {
            Err(format!(
                "policy requires cap {name:?} but it wasn't granted"
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// host:grants conversions
//
// Convert between the plain Rust storage types (EffectiveGrant,
// InterfaceId, Constraint) that HostState / GuestStoreState carry and
// the bindgen-generated WIT types under host::grants::grants. Same
// pattern BootstrapCtx uses — plain Rust in storage, convert at query
// time so the storage shape stays independent of bindgen's output.
// ---------------------------------------------------------------------------

fn iface_to_wit(iface: &InterfaceId) -> host::grants::grants::InterfaceId {
    host::grants::grants::InterfaceId {
        namespace: iface.namespace.clone(),
        package: iface.package.clone(),
        interface: iface.interface.clone(),
        version: iface.version.clone(),
    }
}

fn iface_from_wit(iface: &host::grants::grants::InterfaceId) -> InterfaceId {
    InterfaceId {
        namespace: iface.namespace.clone(),
        package: iface.package.clone(),
        interface: iface.interface.clone(),
        version: iface.version.clone(),
    }
}

fn constraint_to_wit(c: &Constraint) -> host::grants::grants::Constraint {
    use host::grants::grants::Constraint as W;
    match c {
        Constraint::StringValue(k, v) => W::StringValue((k.clone(), v.clone())),
        Constraint::BytesValue(k, v) => W::BytesValue((k.clone(), v.clone())),
        Constraint::IntegerValue(k, v) => W::IntegerValue((k.clone(), *v)),
        Constraint::BooleanValue(k, v) => W::BooleanValue((k.clone(), *v)),
        Constraint::ListStringValue(k, v) => W::ListStringValue((k.clone(), v.clone())),
    }
}

fn grant_to_wit(g: &EffectiveGrant) -> host::grants::grants::EffectiveGrant {
    host::grants::grants::EffectiveGrant {
        interface: iface_to_wit(&g.interface),
        resource: g.resource.clone(),
        operations: g.operations.clone(),
        constraints: g.constraints.iter().map(constraint_to_wit).collect(),
        expires_at: g.expires_at,
        provenance: g.provenance.clone(),
    }
}

fn grants_list(ctx: &GrantsCtx) -> Vec<host::grants::grants::EffectiveGrant> {
    ctx.grants.iter().map(grant_to_wit).collect()
}

fn grants_for(
    ctx: &GrantsCtx,
    iface: &host::grants::grants::InterfaceId,
) -> Vec<host::grants::grants::EffectiveGrant> {
    let needle = iface_from_wit(iface).canonical();
    ctx.grants
        .iter()
        .filter(|g| g.interface.canonical() == needle)
        .map(grant_to_wit)
        .collect()
}

fn grants_require(
    ctx: &GrantsCtx,
    iface: &host::grants::grants::InterfaceId,
    operation: &str,
) -> Result<(), String> {
    let needle = iface_from_wit(iface).canonical();
    let ok = ctx.grants.iter().any(|g| {
        g.interface.canonical() == needle && g.operations.iter().any(|op| op == operation)
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "policy requires grant for ({}, {operation:?}) but none was materialised",
            needle
        ))
    }
}

impl host::grants::grants::Host for HostState {
    fn list_grants(&mut self) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_list(&self.grants)
    }
    fn grants_for_interface(
        &mut self,
        iface: host::grants::grants::InterfaceId,
    ) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_for(&self.grants, &iface)
    }
    fn require(
        &mut self,
        iface: host::grants::grants::InterfaceId,
        operation: String,
    ) -> Result<(), String> {
        grants_require(&self.grants, &iface, &operation)
    }
}

// -----------------------------------------------------------------------------
// Host trait impls on GuestStoreState — inner-store surfaces.
//
// Same bodies as the HostState impls above, reading from the inner
// store's own bootstrap / caps ctx (populated by `with_outer_ctx` at
// store creation). Lets a target loaded via adapter-wasmtime's inner
// ComponentLinker call host:bootstrap.get-artifact / host:caps.has /
// host:wasmtime/runtime-info without the CP-routed path falling back.
// -----------------------------------------------------------------------------

impl host::bootstrap::bootstrap::Host for GuestStoreState {
    fn list_artifacts(&mut self) -> Vec<host::bootstrap::bootstrap::ArtifactDescriptor> {
        self.bootstrap
            .artifacts
            .iter()
            .map(
                |(name, art)| host::bootstrap::bootstrap::ArtifactDescriptor {
                    name: name.clone(),
                    role: art.role.clone(),
                    digest: art.digest.clone(),
                    size: art.bytes.len() as u64,
                },
            )
            .collect()
    }

    fn get_artifact(&mut self, name: String) -> Result<Vec<u8>, String> {
        self.bootstrap
            .artifacts
            .get(&name)
            .map(|a| a.bytes.clone())
            .ok_or_else(|| format!("no artifact named {name:?}"))
    }

    fn args(&mut self) -> Vec<String> {
        self.bootstrap.args.clone()
    }
}

impl host::caps::caps::Host for GuestStoreState {
    fn granted(&mut self) -> Vec<String> {
        self.caps.granted.iter().cloned().collect()
    }

    fn has(&mut self, name: String) -> bool {
        self.caps.granted.contains(&name)
    }

    fn require(&mut self, name: String) -> Result<(), String> {
        if self.caps.granted.contains(&name) {
            Ok(())
        } else {
            Err(format!(
                "policy requires cap {name:?} but it wasn't granted"
            ))
        }
    }
}

impl host::grants::grants::Host for GuestStoreState {
    fn list_grants(&mut self) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_list(&self.grants)
    }
    fn grants_for_interface(
        &mut self,
        iface: host::grants::grants::InterfaceId,
    ) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_for(&self.grants, &iface)
    }
    fn require(
        &mut self,
        iface: host::grants::grants::InterfaceId,
        operation: String,
    ) -> Result<(), String> {
        grants_require(&self.grants, &iface, &operation)
    }
}

impl w::runtime_info::Host for GuestStoreState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION.to_string()
    }
}

impl crate::latest::host::wasmtime::runtime_info::Host for GuestStoreState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION_LATEST.to_string()
    }
    fn embedder_name(&mut self) -> String {
        EMBEDDER_NAME.to_string()
    }
}
