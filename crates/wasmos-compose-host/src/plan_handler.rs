//! Host-side satisfier for `sys:compose/plan@1.0.0`.
//!
//! Companion to [`crate::HostSysComposeEmit`] — where the emit
//! handler wraps `wasmos_compose::compose` (the composer), this
//! handler wraps `wasmos_compose::plan::PlanV1`'s codec + validator
//! surface. Between the two, a wasm guest importing both interfaces
//! (typical shape for consumers of the sibling `wasmos-compose-guest`
//! rlib) can build a plan, digest it, and hand it to the composer
//! all through native Rust — no CBOR hand-holding by the guest,
//! no partial coverage.
//!
//! # Interface coverage
//!
//! Every verb declared in `wit/deps/sys-compose/plan.wit` is
//! wired here:
//!
//! - `serialize(plan: plan-v1) -> result<list<u8>, error>` →
//!   [`PlanV1::to_cbor`](wasmos_compose::PlanV1::to_cbor)
//! - `deserialize(bytes: list<u8>) -> result<plan-v1, error>` →
//!   [`PlanV1::from_cbor`](wasmos_compose::PlanV1::from_cbor)
//! - `validate(plan: plan-v1) -> result<_, error>` →
//!   [`PlanV1::validate`](wasmos_compose::PlanV1::validate)
//! - `compute-digest(plan: plan-v1) -> result<digest, error>` →
//!   [`PlanV1::compute_digest`](wasmos_compose::PlanV1::compute_digest)
//!
//! # Wire types
//!
//! Because `sys:compose/plan`'s methods take `plan-v1` (a
//! nested-record WIT type) rather than the CBOR-bytes shim
//! `HostSysComposeEmit::compose` still uses (see the note at
//! `crate::HostSysComposeEmit::compose`), this module carries
//! a `WitRecord`/`WitEnum`-derived mirror of every plan-v1
//! sub-type so the `#[host_iface(sync)]` dispatch code can lift
//! the wasmtime canonical-ABI record automatically.
//!
//! [`From`]/[`Into`] impls between each `*Wire` type and the
//! corresponding `wasmos_compose::*` type provide the bridge
//! into the native codec.

use bytes::Bytes;
use wasmos_compose::{
    Capability as ComposeCapability, CapabilityLevel as ComposeCapabilityLevel,
    ComponentSpec as ComposeComponentSpec, DeterminismMode as ComposeDeterminismMode,
    ExplicitExport as ComposeExplicitExport, ImportBinding as ComposeImportBinding,
    LinkageMode as ComposeLinkageMode, PlanV1, Policy as ComposePolicy,
    ResourceLimits as ComposeResourceLimits, SecretBinding as ComposeSecretBinding,
};
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeResult, WitEnum, WitRecord,
};

use crate::SysComposeError;

/// Canonical interface name the guest imports + this handler
/// registers under. Matches `wit/deps/sys-compose/plan.wit`.
pub const PLAN_INTERFACE_NAME: &str = "sys:compose/plan@1.0.0";

// ── Wire enums ──────────────────────────────────────────────────

/// Wire mirror of `sys:compose/types::determinism-mode`. The
/// Rust `PascalCase` variants auto-derive to kebab-case discriminants
/// (`Strict` → `"strict"`), matching the WIT declaration verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum DeterminismModeWire {
    /// Strict deterministic execution required.
    Strict,
    /// Non-deterministic operations audited but permitted.
    Audit,
    /// Non-deterministic operations freely allowed.
    Relaxed,
}

impl From<ComposeDeterminismMode> for DeterminismModeWire {
    fn from(m: ComposeDeterminismMode) -> Self {
        match m {
            ComposeDeterminismMode::Strict => Self::Strict,
            ComposeDeterminismMode::Audit => Self::Audit,
            ComposeDeterminismMode::Relaxed => Self::Relaxed,
        }
    }
}

impl From<DeterminismModeWire> for ComposeDeterminismMode {
    fn from(m: DeterminismModeWire) -> Self {
        match m {
            DeterminismModeWire::Strict => Self::Strict,
            DeterminismModeWire::Audit => Self::Audit,
            DeterminismModeWire::Relaxed => Self::Relaxed,
        }
    }
}

/// Wire mirror of `sys:compose/types::linkage-mode`. The WIT
/// `%static` escape is a keyword collision only — the wire form
/// is `"static"`, which the kebab-case derive on Rust `Static`
/// produces automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum LinkageModeWire {
    /// Imports merged into one sealed artifact at emit time.
    Static,
    /// Imports bound at exec time via the compose:dynlink bridge.
    Runtime,
}

impl From<ComposeLinkageMode> for LinkageModeWire {
    fn from(m: ComposeLinkageMode) -> Self {
        match m {
            ComposeLinkageMode::Static => Self::Static,
            ComposeLinkageMode::Runtime => Self::Runtime,
        }
    }
}

impl From<LinkageModeWire> for ComposeLinkageMode {
    fn from(m: LinkageModeWire) -> Self {
        match m {
            LinkageModeWire::Static => Self::Static,
            LinkageModeWire::Runtime => Self::Runtime,
        }
    }
}

/// Wire mirror of `sys:compose/types::capability-level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum CapabilityLevelWire {
    /// Composer must satisfy this capability or fail.
    Required,
    /// Composer should satisfy this capability if possible.
    Optional,
}

impl From<ComposeCapabilityLevel> for CapabilityLevelWire {
    fn from(l: ComposeCapabilityLevel) -> Self {
        match l {
            ComposeCapabilityLevel::Required => Self::Required,
            ComposeCapabilityLevel::Optional => Self::Optional,
        }
    }
}

impl From<CapabilityLevelWire> for ComposeCapabilityLevel {
    fn from(l: CapabilityLevelWire) -> Self {
        match l {
            CapabilityLevelWire::Required => Self::Required,
            CapabilityLevelWire::Optional => Self::Optional,
        }
    }
}

// ── Wire records ────────────────────────────────────────────────

/// Wire mirror of `sys:compose/types::capability`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct CapabilityWire {
    /// Capability name (see wasmos naming grammar).
    pub name: String,
    /// Whether the composer must vs. should provide it.
    pub level: CapabilityLevelWire,
}

impl From<ComposeCapability> for CapabilityWire {
    fn from(c: ComposeCapability) -> Self {
        Self {
            name: c.name,
            level: c.level.into(),
        }
    }
}

impl From<CapabilityWire> for ComposeCapability {
    fn from(c: CapabilityWire) -> Self {
        Self {
            name: c.name,
            level: c.level.into(),
        }
    }
}

/// Wire mirror of `sys:compose/types::resource-limits`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct ResourceLimitsWire {
    /// CPU time budget in milliseconds.
    pub cpu_ms: Option<u64>,
    /// Memory ceiling in bytes.
    pub memory_bytes: Option<u64>,
    /// Cap on I/O operations.
    pub io_ops: Option<u64>,
}

impl From<ComposeResourceLimits> for ResourceLimitsWire {
    fn from(r: ComposeResourceLimits) -> Self {
        Self {
            cpu_ms: r.cpu_ms,
            memory_bytes: r.memory_bytes,
            io_ops: r.io_ops,
        }
    }
}

impl From<ResourceLimitsWire> for ComposeResourceLimits {
    fn from(r: ResourceLimitsWire) -> Self {
        Self {
            cpu_ms: r.cpu_ms,
            memory_bytes: r.memory_bytes,
            io_ops: r.io_ops,
        }
    }
}

/// Wire mirror of `sys:compose/types::policy`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct PolicyWire {
    /// Requested determinism mode.
    pub determinism: DeterminismModeWire,
    /// Capabilities the guest asks the composer to provide.
    pub capabilities: Vec<CapabilityWire>,
    /// Tenant scope for isolation.
    pub tenant: Option<String>,
    /// Per-dimension resource caps.
    pub limits: ResourceLimitsWire,
}

impl From<ComposePolicy> for PolicyWire {
    fn from(p: ComposePolicy) -> Self {
        Self {
            determinism: p.determinism.into(),
            capabilities: p.capabilities.into_iter().map(Into::into).collect(),
            tenant: p.tenant,
            limits: p.limits.into(),
        }
    }
}

impl From<PolicyWire> for ComposePolicy {
    fn from(p: PolicyWire) -> Self {
        Self {
            determinism: p.determinism.into(),
            capabilities: p.capabilities.into_iter().map(Into::into).collect(),
            tenant: p.tenant,
            limits: p.limits.into(),
        }
    }
}

/// Wire mirror of `sys:compose/plan::component-spec`.
///
/// The `digest` field uses [`Bytes`] rather than `Vec<u8>` so
/// the wasmtime lift path's `list<u8> → Value::Bytes`
/// canonicalisation lifts into the field's `WitBridge` impl
/// cleanly. `Vec<u8>` in a `WitRecord` field expects
/// `Value::List(Value::U8*)` — a shape the abstraction layer
/// does NOT produce on lift; the mismatch surfaces as a
/// `from_value` runtime error. See runtime/api/src/wit_enum.rs
/// for the divergence rationale.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct ComponentSpecWire {
    /// Component identifier.
    pub id: String,
    /// SHA-256 of the component's bytes.
    pub digest: Bytes,
    /// Source location, typically `git://` or `oci://`.
    pub source: Option<String>,
}

impl From<ComposeComponentSpec> for ComponentSpecWire {
    fn from(c: ComposeComponentSpec) -> Self {
        Self {
            id: c.id,
            digest: Bytes::from(c.digest),
            source: c.source,
        }
    }
}

impl From<ComponentSpecWire> for ComposeComponentSpec {
    fn from(c: ComponentSpecWire) -> Self {
        Self {
            id: c.id,
            digest: c.digest.to_vec(),
            source: c.source,
        }
    }
}

/// Wire mirror of `sys:compose/plan::import-binding`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct ImportBindingWire {
    /// Consumer (socket) component id — `None` = plan root.
    pub consumer_id: Option<String>,
    /// Import name in the consumer's world.
    pub import_name: String,
    /// Provider (plug) component id.
    pub provider_id: String,
    /// Export name in the provider's world.
    pub export_name: String,
    /// Optional interface-name override for wac-graph matching.
    pub rename: Option<String>,
}

impl From<ComposeImportBinding> for ImportBindingWire {
    fn from(b: ComposeImportBinding) -> Self {
        Self {
            consumer_id: b.consumer_id,
            import_name: b.import_name,
            provider_id: b.provider_id,
            export_name: b.export_name,
            rename: b.rename,
        }
    }
}

impl From<ImportBindingWire> for ComposeImportBinding {
    fn from(b: ImportBindingWire) -> Self {
        Self {
            consumer_id: b.consumer_id,
            import_name: b.import_name,
            provider_id: b.provider_id,
            export_name: b.export_name,
            rename: b.rename,
        }
    }
}

/// Wire mirror of `sys:compose/plan::secret-binding`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct SecretBindingWire {
    /// Identifier used to refer to this secret from the plan.
    pub secret_id: String,
    /// Backend URI naming where the runtime resolves it.
    pub backend_uri: String,
}

impl From<ComposeSecretBinding> for SecretBindingWire {
    fn from(b: ComposeSecretBinding) -> Self {
        Self {
            secret_id: b.secret_id,
            backend_uri: b.backend_uri,
        }
    }
}

impl From<SecretBindingWire> for ComposeSecretBinding {
    fn from(b: SecretBindingWire) -> Self {
        Self {
            secret_id: b.secret_id,
            backend_uri: b.backend_uri,
        }
    }
}

/// Wire mirror of `sys:compose/plan::explicit-export`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct ExplicitExportWire {
    /// Non-root component whose export is being surfaced.
    pub source_instance: String,
    /// Fully qualified WIT interface name to re-export.
    pub interface_name: String,
}

impl From<ComposeExplicitExport> for ExplicitExportWire {
    fn from(e: ComposeExplicitExport) -> Self {
        Self {
            source_instance: e.source_instance,
            interface_name: e.interface_name,
        }
    }
}

impl From<ExplicitExportWire> for ComposeExplicitExport {
    fn from(e: ExplicitExportWire) -> Self {
        Self {
            source_instance: e.source_instance,
            interface_name: e.interface_name,
        }
    }
}

/// Wire mirror of `sys:compose/plan::plan-v1`.
///
/// The full plan record — every field maps 1:1 onto the WIT.
/// Bidirectional [`From`]/[`Into`] impls bridge to
/// [`wasmos_compose::PlanV1`] so the codec's native surface
/// stays authoritative.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct PlanV1Wire {
    /// Schema version — must equal `"1"`.
    pub version: String,
    /// Component id of the plan's root.
    pub root: String,
    /// All components referenced by the plan.
    pub components: Vec<ComponentSpecWire>,
    /// Import/export wiring between components.
    pub bindings: Vec<ImportBindingWire>,
    /// Named secret bindings.
    pub secrets: Vec<SecretBindingWire>,
    /// Composer/execution policy.
    pub policy: PolicyWire,
    /// Whether imports are sealed at emit or bound at exec.
    pub linkage: LinkageModeWire,
    /// Non-root exports to surface at the outer world.
    pub explicit_exports: Vec<ExplicitExportWire>,
}

impl From<PlanV1> for PlanV1Wire {
    fn from(p: PlanV1) -> Self {
        Self {
            version: p.version,
            root: p.root,
            components: p.components.into_iter().map(Into::into).collect(),
            bindings: p.bindings.into_iter().map(Into::into).collect(),
            secrets: p.secrets.into_iter().map(Into::into).collect(),
            policy: p.policy.into(),
            linkage: p.linkage.into(),
            explicit_exports: p.explicit_exports.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<PlanV1Wire> for PlanV1 {
    fn from(p: PlanV1Wire) -> Self {
        Self {
            version: p.version,
            root: p.root,
            components: p.components.into_iter().map(Into::into).collect(),
            bindings: p.bindings.into_iter().map(Into::into).collect(),
            secrets: p.secrets.into_iter().map(Into::into).collect(),
            policy: p.policy.into(),
            linkage: p.linkage.into(),
            explicit_exports: p.explicit_exports.into_iter().map(Into::into).collect(),
        }
    }
}

// ── Handler ─────────────────────────────────────────────────────

/// Handler backing `sys:compose/plan@1.0.0`.
///
/// Stateless — every verb is a pure delegation to
/// [`wasmos_compose::PlanV1`]. Consumers construct one per
/// registration and install via [`Self::install_on`].
///
/// # Use
///
/// ```ignore
/// use wasmos_compose_host::{HostSysComposePlan, HostSysComposeEmit,
///     InMemoryArtifactCache};
/// use wasmos_runtime_api::HostImports;
/// use std::collections::HashMap;
///
/// let blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
/// let imports = HostSysComposePlan::new()
///     .install_on(HostImports::new());
/// let imports = HostSysComposeEmit::new(blobs, InMemoryArtifactCache::default())
///     .install_on(imports);
/// // `imports` now satisfies both sys:compose interfaces.
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct HostSysComposePlan;

impl HostSysComposePlan {
    /// Construct a fresh handler. No configuration knobs — the
    /// codec + validator are stateless.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Install `self` on `imports` under [`PLAN_INTERFACE_NAME`].
    /// Returns the updated `HostImports` for chained registration.
    #[must_use]
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(PLAN_INTERFACE_NAME, self)
    }
}

/// Wasmos-native handler impl. The `#[host_iface(sync)]` macro
/// generates the per-method dispatch keyed on the WIT method name;
/// each fn receives lifted `Vec<Value>` args, unpacks them into
/// the declared Rust types (using the `WitRecord`/`WitEnum` derives
/// on the wire types above), delegates to the native codec, and
/// lowers the return value back into `Vec<Value>` for the wasmtime
/// canonical-ABI adapter.
#[host_iface(sync)]
impl HostSysComposePlan {
    /// `serialize(plan: plan-v1) -> result<list<u8>, error>` —
    /// encode a plan to canonical CBOR bytes. Delegates to
    /// [`compose::PlanV1::to_cbor`].
    fn serialize(
        &self,
        _ctx: &mut HostCallContext<'_>,
        plan: PlanV1Wire,
    ) -> RuntimeResult<Result<Vec<u8>, SysComposeError>> {
        let plan: PlanV1 = plan.into();
        Ok(plan.to_cbor().map_err(Into::into))
    }

    /// `deserialize(bytes: list<u8>) -> result<plan-v1, error>`
    /// — inverse of `serialize`. Delegates to
    /// [`compose::PlanV1::from_cbor`].
    fn deserialize(
        &self,
        _ctx: &mut HostCallContext<'_>,
        bytes: Vec<u8>,
    ) -> RuntimeResult<Result<PlanV1Wire, SysComposeError>> {
        Ok(PlanV1::from_cbor(&bytes)
            .map(Into::into)
            .map_err(Into::into))
    }

    /// `validate(plan: plan-v1) -> result<_, error>` — structural
    /// checks without composing. Delegates to
    /// [`compose::PlanV1::validate`].
    fn validate(
        &self,
        _ctx: &mut HostCallContext<'_>,
        plan: PlanV1Wire,
    ) -> RuntimeResult<Result<(), SysComposeError>> {
        let plan: PlanV1 = plan.into();
        Ok(plan.validate().map_err(Into::into))
    }

    /// `compute-digest(plan: plan-v1) -> result<digest, error>` —
    /// SHA-256 of the canonical CBOR bytes. Delegates to
    /// [`compose::PlanV1::compute_digest`].
    #[method("compute-digest")]
    fn compute_digest(
        &self,
        _ctx: &mut HostCallContext<'_>,
        plan: PlanV1Wire,
    ) -> RuntimeResult<Result<Vec<u8>, SysComposeError>> {
        let plan: PlanV1 = plan.into();
        Ok(plan.compute_digest().map_err(Into::into))
    }
}

// ── Tests ───────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};
    use wasmos_runtime_api::{HostCallCtxImpl, RuntimeError, SyncHostCall, Value, WitBridge};

    // Reuse-friendly stub ctx — the plan interface has no
    // resource types, so both new_host_resource / resource_rep
    // paths panic on any test that reaches them.
    struct StubCtx;
    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            Err(RuntimeError::msg(
                "sys:compose/plan stub ctx: no resource types on this interface",
            ))
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Err(RuntimeError::msg(
                "sys:compose/plan stub ctx: no resource types on this interface",
            ))
        }
    }

    fn ctx() -> HostCallContext<'static> {
        let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
        HostCallContext::new(boxed)
    }

    fn empty_plan() -> PlanV1 {
        PlanV1 {
            version: PlanV1::VERSION.to_string(),
            root: "root".to_string(),
            components: vec![ComposeComponentSpec {
                id: "root".to_string(),
                digest: vec![],
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: ComposePolicy {
                determinism: ComposeDeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ComposeResourceLimits::default(),
            },
            linkage: ComposeLinkageMode::Static,
            explicit_exports: vec![],
        }
    }

    /// A plan with every optional field populated + every list
    /// non-empty + every enum on its non-default variant. Used
    /// to exercise dispatch through the full record shape, not
    /// just the minimal one `empty_plan` covers.
    ///
    /// The bindings + explicit-exports name components that DO
    /// exist in `components` so `validate()` accepts the plan —
    /// tests wanting the invalid-graph error path build a
    /// separate variant.
    fn populated_plan() -> PlanV1 {
        PlanV1 {
            version: PlanV1::VERSION.to_string(),
            root: "root".to_string(),
            components: vec![
                ComposeComponentSpec {
                    id: "root".to_string(),
                    digest: vec![1, 2, 3, 4],
                    source: Some("git://example.com/root.wasm".to_string()),
                },
                ComposeComponentSpec {
                    id: "plug".to_string(),
                    digest: vec![5, 6, 7, 8],
                    source: None,
                },
            ],
            bindings: vec![ComposeImportBinding {
                consumer_id: Some("root".to_string()),
                import_name: "example:host/echo".to_string(),
                provider_id: "plug".to_string(),
                export_name: "wasi:http/incoming-handler".to_string(),
                rename: Some("example:host/echo".to_string()),
            }],
            secrets: vec![ComposeSecretBinding {
                secret_id: "db-password".to_string(),
                backend_uri: "vault://kv/db".to_string(),
            }],
            policy: ComposePolicy {
                determinism: ComposeDeterminismMode::Audit,
                capabilities: vec![ComposeCapability {
                    name: "wasi-p2".to_string(),
                    level: ComposeCapabilityLevel::Required,
                }],
                tenant: Some("tenant-a".to_string()),
                limits: ComposeResourceLimits {
                    cpu_ms: Some(1_000),
                    memory_bytes: Some(64 * 1024 * 1024),
                    io_ops: Some(500),
                },
            },
            linkage: ComposeLinkageMode::Runtime,
            explicit_exports: vec![ComposeExplicitExport {
                source_instance: "plug".to_string(),
                interface_name: "sqlite:extension/types@0.1.0".to_string(),
            }],
        }
    }

    #[test]
    fn wire_round_trip_preserves_every_field() {
        // Non-trivial plan — every optional field populated, every
        // enum on its non-default variant, every list non-empty.
        // Bidirectional From/Into must be lossless.
        let compose_plan = PlanV1 {
            version: PlanV1::VERSION.to_string(),
            root: "root".to_string(),
            components: vec![
                ComposeComponentSpec {
                    id: "root".to_string(),
                    digest: vec![1, 2, 3, 4],
                    source: Some("git://example.com/root.wasm".to_string()),
                },
                ComposeComponentSpec {
                    id: "plug".to_string(),
                    digest: vec![5, 6, 7, 8],
                    source: None,
                },
            ],
            bindings: vec![ComposeImportBinding {
                consumer_id: Some("root".to_string()),
                import_name: "example:host/echo".to_string(),
                provider_id: "plug".to_string(),
                export_name: "wasi:http/incoming-handler".to_string(),
                rename: Some("example:host/echo".to_string()),
            }],
            secrets: vec![ComposeSecretBinding {
                secret_id: "db-password".to_string(),
                backend_uri: "vault://kv/db".to_string(),
            }],
            policy: ComposePolicy {
                determinism: ComposeDeterminismMode::Audit,
                capabilities: vec![ComposeCapability {
                    name: "wasi-p2".to_string(),
                    level: ComposeCapabilityLevel::Required,
                }],
                tenant: Some("tenant-a".to_string()),
                limits: ComposeResourceLimits {
                    cpu_ms: Some(1_000),
                    memory_bytes: Some(64 * 1024 * 1024),
                    io_ops: Some(500),
                },
            },
            linkage: ComposeLinkageMode::Runtime,
            explicit_exports: vec![ComposeExplicitExport {
                source_instance: "plug".to_string(),
                interface_name: "sqlite:extension/types@0.1.0".to_string(),
            }],
        };
        let wire: PlanV1Wire = compose_plan.clone().into();
        let back: PlanV1 = wire.into();
        assert_eq!(compose_plan, back);
    }

    #[test]
    fn compute_digest_matches_native_sha256_of_canonical_cbor() {
        // The dispatch path must produce the same digest as
        // hashing the plan's own canonical CBOR — that's the
        // whole contract.
        let plan = empty_plan();
        let expected = {
            let bytes = plan.to_cbor().expect("cbor");
            let mut h = Sha256::new();
            h.update(&bytes);
            h.finalize().to_vec()
        };

        let handler = HostSysComposePlan::new();
        let wire: PlanV1Wire = plan.into();
        let mut c = ctx();
        let out = handler
            .call(&mut c, "compute-digest", vec![wire.to_value()])
            .expect("dispatch");
        let digest = match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(bytes) => bytes
                    .iter()
                    .map(|v| match v {
                        Value::U8(b) => *b,
                        other => panic!("digest byte not U8: {other:?}"),
                    })
                    .collect::<Vec<_>>(),
                other => panic!("digest not list: {other:?}"),
            },
            other => panic!("unexpected compute-digest shape: {other:?}"),
        };
        assert_eq!(digest, expected);
    }

    #[test]
    fn serialize_then_deserialize_via_dispatch_round_trips() {
        let plan = empty_plan();
        let expected_wire: PlanV1Wire = plan.clone().into();

        let handler = HostSysComposePlan::new();

        // Step 1: dispatch serialize.
        let mut c = ctx();
        let out = handler
            .call(&mut c, "serialize", vec![expected_wire.to_value()])
            .expect("dispatch serialize");
        let cbor = match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(bytes) => bytes
                    .iter()
                    .map(|v| match v {
                        Value::U8(b) => *b,
                        other => panic!("byte not U8: {other:?}"),
                    })
                    .collect::<Vec<_>>(),
                other => panic!("serialize payload not list: {other:?}"),
            },
            other => panic!("unexpected serialize shape: {other:?}"),
        };

        // Step 2: dispatch deserialize on the produced bytes.
        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "deserialize",
                vec![Value::List(cbor.into_iter().map(Value::U8).collect())],
            )
            .expect("dispatch deserialize");
        let plan_back = match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => {
                PlanV1Wire::from_value(*payload.clone()).expect("lift PlanV1Wire")
            }
            other => panic!("unexpected deserialize shape: {other:?}"),
        };
        assert_eq!(plan_back, expected_wire);
    }

    #[test]
    fn validate_returns_ok_on_a_well_formed_plan() {
        let plan = empty_plan();
        let handler = HostSysComposePlan::new();
        let wire: PlanV1Wire = plan.into();
        let mut c = ctx();
        let out = handler
            .call(&mut c, "validate", vec![wire.to_value()])
            .expect("dispatch");
        // WIT `result<_, error>` — Ok arm carries no payload.
        match out.as_slice() {
            [Value::Result(Ok(None))] => {}
            other => panic!("expected Ok(None), got {other:?}"),
        }
    }

    #[test]
    fn validate_surfaces_plan_invalid_schema_on_wrong_version() {
        // `PlanV1::validate` rejects a wrong version string with
        // ErrorCode::PlanInvalidSchema; the wire round-trip must
        // preserve that exact code.
        let mut plan = empty_plan();
        plan.version = "0.9".to_string(); // deliberately wrong
        let handler = HostSysComposePlan::new();
        let wire: PlanV1Wire = plan.into();
        let mut c = ctx();
        let out = handler
            .call(&mut c, "validate", vec![wire.to_value()])
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Record(fields) => {
                    let code = fields
                        .iter()
                        .find(|(k, _)| k == "code")
                        .expect("code field");
                    match &code.1 {
                        Value::Variant { discriminant, .. } => {
                            assert_eq!(discriminant, "plan-invalid-schema");
                        }
                        other => panic!("code not a variant: {other:?}"),
                    }
                }
                other => panic!("err payload not a record: {other:?}"),
            },
            other => panic!("expected Result(Err(...)), got {other:?}"),
        }
    }

    #[test]
    fn install_registers_the_canonical_interface() {
        let imports = HostSysComposePlan::new().install_on(HostImports::new());
        assert!(
            imports.get(PLAN_INTERFACE_NAME).is_some(),
            "handler should register under {PLAN_INTERFACE_NAME}"
        );
    }

    #[test]
    fn unknown_method_returns_a_clean_error() {
        let handler = HostSysComposePlan::new();
        let mut c = ctx();
        let err = handler
            .call(&mut c, "does-not-exist", vec![])
            .expect_err("unknown method should error");
        // The macro emits a canonical error naming the method +
        // the interface.
        let msg = err.to_string();
        assert!(
            msg.contains("does-not-exist"),
            "unknown-method error should name the missing method, got {msg}"
        );
    }

    // ── Populated-plan dispatch coverage ────────────────────────
    //
    // The tests above exercise dispatch against `empty_plan`.
    // These prove the same dispatch path works with every
    // optional field populated (bindings, secrets, explicit-
    // exports, tenant, limits, capabilities) — the WitBridge
    // record-lift on the harder shapes has to round-trip cleanly
    // for a real cognitionc-produced plan to reach the composer
    // via the wire.

    #[test]
    fn compute_digest_via_dispatch_agrees_with_native_on_populated_plan() {
        let plan = populated_plan();
        let expected = plan.compute_digest().expect("native compute_digest");

        let handler = HostSysComposePlan::new();
        let wire: PlanV1Wire = plan.into();
        let mut c = ctx();
        let out = handler
            .call(&mut c, "compute-digest", vec![wire.to_value()])
            .expect("dispatch");
        let digest = match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(bytes) => bytes
                    .iter()
                    .map(|v| match v {
                        Value::U8(b) => *b,
                        other => panic!("digest byte not U8: {other:?}"),
                    })
                    .collect::<Vec<_>>(),
                other => panic!("digest not list: {other:?}"),
            },
            other => panic!("unexpected compute-digest shape: {other:?}"),
        };
        assert_eq!(
            digest, expected,
            "dispatch-computed digest of a populated plan must match \
             the native `PlanV1::compute_digest` output — any drift \
             means the WitBridge derive on some sub-record isn't \
             round-tripping the canonical CBOR-ordered field layout",
        );
    }

    #[test]
    fn serialize_deserialize_dispatch_round_trip_on_populated_plan() {
        // Populate → serialize dispatch → deserialize dispatch →
        // must equal the input verbatim. Proves every wire type
        // (records, enums, options, lists) round-trips through the
        // WitBridge derive on both directions.
        let plan = populated_plan();
        let expected_wire: PlanV1Wire = plan.into();
        let handler = HostSysComposePlan::new();

        let mut c = ctx();
        let out = handler
            .call(&mut c, "serialize", vec![expected_wire.to_value()])
            .expect("dispatch serialize");
        let cbor = match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => match payload.as_ref() {
                Value::List(bytes) => bytes
                    .iter()
                    .map(|v| match v {
                        Value::U8(b) => *b,
                        other => panic!("byte not U8: {other:?}"),
                    })
                    .collect::<Vec<_>>(),
                other => panic!("serialize payload not list: {other:?}"),
            },
            other => panic!("unexpected serialize shape: {other:?}"),
        };

        let mut c = ctx();
        let out = handler
            .call(
                &mut c,
                "deserialize",
                vec![Value::List(cbor.into_iter().map(Value::U8).collect())],
            )
            .expect("dispatch deserialize");
        let plan_back = match out.as_slice() {
            [Value::Result(Ok(Some(payload)))] => {
                PlanV1Wire::from_value(*payload.clone()).expect("lift PlanV1Wire")
            }
            other => panic!("unexpected deserialize shape: {other:?}"),
        };
        assert_eq!(plan_back, expected_wire);
    }

    #[test]
    fn validate_via_dispatch_catches_binding_to_unknown_provider() {
        // A plan whose binding references a provider not in
        // `components` fails `PlanV1::validate` with
        // `PlanInvalidGraph`. Prove that surfaces cleanly through
        // the dispatch layer with the WIT error record shape
        // downstream code expects.
        let mut plan = populated_plan();
        // Point the (only) binding at a provider id that doesn't
        // exist. The other-side check ("plug") still exists.
        plan.bindings[0].provider_id = "ghost".to_string();
        let handler = HostSysComposePlan::new();
        let wire: PlanV1Wire = plan.into();

        let mut c = ctx();
        let out = handler
            .call(&mut c, "validate", vec![wire.to_value()])
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Record(fields) => {
                    let code = fields
                        .iter()
                        .find(|(k, _)| k == "code")
                        .expect("code field");
                    match &code.1 {
                        Value::Variant { discriminant, .. } => {
                            assert_eq!(discriminant, "plan-invalid-graph");
                        }
                        other => panic!("code not a variant: {other:?}"),
                    }
                }
                other => panic!("err payload not a record: {other:?}"),
            },
            other => panic!("expected Result(Err(...)), got {other:?}"),
        }
    }
}
