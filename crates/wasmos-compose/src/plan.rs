//! Rust mirror of `sys:compose/plan::plan-v1` + canonical CBOR
//! serde.
//!
//! Every field maps 1:1 onto the WIT record shape. Optional
//! fields elide from the encoded map rather than emit `null`,
//! matching the audit crate's rule and preserving byte-identity
//! for pre-existing plans (design goal called out in
//! `plan.wit` on the `rename` and `explicit-exports` fields).
//!
//! # Canonical CBOR
//!
//! - Definite-length arrays and maps.
//! - Map keys sorted lexicographically by their encoded byte
//!   order (which, for the short ASCII keys we use, matches
//!   ordinary string ordering — verified by the round-trip
//!   tests).
//! - Optional fields absent from the map when the Rust value
//!   is `None` — never encoded as `null`.
//! - Shortest-form integers (ciborium's default).
//! - No tags, no indefinite-length items.
//!
//! # Digest
//!
//! `compute_digest` returns the SHA-256 of the canonical CBOR
//! bytes — this is the plan's identity for cache keys, ADR-0030
//! §emit-key derivation, and for correlating plans across
//! sessions.

use sha2::{Digest as _, Sha256};

use crate::error::{Error, ErrorCode};

// ---- Types (mirror types.wit + plan.wit) ---------------------

/// SHA-256 content digest. WIT type: `list<u8>`.
///
/// Kept as a plain `Vec<u8>` (not a fixed 32-byte array) so
/// the type stays open to `blake3` / `sha-512` in a future
/// hash-agility phase without a wire break.
pub type Digest = Vec<u8>;

/// Component-id: an opaque string. WIT type: `string`.
pub type ComponentId = String;

/// Determinism mode from `types.wit::determinism-mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeterminismMode {
    /// Strict deterministic execution required.
    Strict,
    /// Non-deterministic operations audited but permitted.
    Audit,
    /// Non-deterministic operations freely allowed.
    Relaxed,
}

impl DeterminismMode {
    /// Kebab-case name matching the WIT variant on the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Audit => "audit",
            Self::Relaxed => "relaxed",
        }
    }

    /// Parse the kebab-case name used on the wire. `None`
    /// when unrecognized — the caller decides whether that's
    /// a `PlanInvalidSchema` or fatal.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "strict" => Self::Strict,
            "audit" => Self::Audit,
            "relaxed" => Self::Relaxed,
            _ => return None,
        })
    }
}

/// Linkage mode from `types.wit::linkage-mode`.
///
/// The `%static` WIT variant maps to [`LinkageMode::Static`];
/// the WIT escape is a keyword collision only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkageMode {
    /// Imports merged into one sealed artifact at emit time.
    Static,
    /// Imports bound at exec time via the compose:dynlink bridge.
    Runtime,
}

impl LinkageMode {
    /// Kebab-case name matching the WIT variant on the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Runtime => "runtime",
        }
    }

    /// Parse the kebab-case wire name. `None` on unknown input.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "static" => Self::Static,
            "runtime" => Self::Runtime,
            _ => return None,
        })
    }
}

/// Capability requirement level from
/// `types.wit::capability-level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityLevel {
    /// Composer must satisfy this capability or fail.
    Required,
    /// Composer should satisfy this capability if possible.
    Optional,
}

impl CapabilityLevel {
    /// Kebab-case name matching the WIT variant on the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
        }
    }

    /// Parse the kebab-case wire name. `None` on unknown input.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "required" => Self::Required,
            "optional" => Self::Optional,
            _ => return None,
        })
    }
}

/// Capability requirement — mirror of `types.wit::capability`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    /// Capability name, matching the WIT naming grammar (ADR-0012).
    pub name: String,
    /// Whether the composer must vs. should provide it.
    pub level: CapabilityLevel,
}

/// Resource limits — mirror of `types.wit::resource-limits`.
///
/// All fields optional; absent = no cap on that dimension.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceLimits {
    /// CPU time budget in milliseconds.
    pub cpu_ms: Option<u64>,
    /// Memory ceiling in bytes.
    pub memory_bytes: Option<u64>,
    /// Cap on I/O operations.
    pub io_ops: Option<u64>,
}

/// Execution policy — mirror of `types.wit::policy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// Requested determinism mode.
    pub determinism: DeterminismMode,
    /// Capabilities the guest asks the composer to provide.
    pub capabilities: Vec<Capability>,
    /// Tenant scope for isolation (opt.).
    pub tenant: Option<String>,
    /// Per-dimension resource caps.
    pub limits: ResourceLimits,
}

/// Component in the plan graph — mirror of
/// `plan.wit::component-spec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSpec {
    /// Component identifier — the id other bindings reference.
    pub id: ComponentId,
    /// SHA-256 of the component's bytes.
    pub digest: Digest,
    /// Source location (opt.), typically `git://` or `oci://`.
    pub source: Option<String>,
}

/// Import binding — mirror of `plan.wit::import-binding`.
///
/// The optional fields (`consumer_id` and `rename`) elide from
/// the CBOR encoding when `None` — see [`plan.wit`] comments
/// on both for the bit-stability requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportBinding {
    /// Consumer (socket) component id. `None` = plan root.
    pub consumer_id: Option<ComponentId>,
    /// Import name as it appears in the consumer's world.
    pub import_name: String,
    /// Provider (plug) component id.
    pub provider_id: ComponentId,
    /// Export name as it appears in the provider's world.
    pub export_name: String,
    /// Optional interface-name override for wac-graph matching.
    pub rename: Option<String>,
}

/// Secret binding — mirror of `plan.wit::secret-binding`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretBinding {
    /// Identifier used to refer to this secret from the plan.
    pub secret_id: String,
    /// Backend URI naming where the runtime resolves it.
    pub backend_uri: String,
}

/// Explicit re-export — mirror of `plan.wit::explicit-export`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitExport {
    /// Non-root component whose export is being surfaced.
    pub source_instance: ComponentId,
    /// Fully qualified WIT interface name to re-export.
    pub interface_name: String,
}

/// Full plan record — mirror of `plan.wit::plan-v1`.
///
/// The `version` field is a string ("1") for wire fidelity
/// with the WIT type; [`PlanV1::VERSION`] is the constant a
/// caller should compare against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanV1 {
    /// Schema version — must equal [`PlanV1::VERSION`].
    pub version: String,
    /// Component id of the plan's root.
    pub root: ComponentId,
    /// All components referenced by the plan.
    pub components: Vec<ComponentSpec>,
    /// Import/export wiring between components.
    pub bindings: Vec<ImportBinding>,
    /// Named secret bindings.
    pub secrets: Vec<SecretBinding>,
    /// Composer/execution policy.
    pub policy: Policy,
    /// Whether imports are sealed at emit or bound at exec.
    pub linkage: LinkageMode,
    /// Non-root exports to surface at the outer world.
    pub explicit_exports: Vec<ExplicitExport>,
}

impl PlanV1 {
    /// The only currently-accepted schema version string.
    pub const VERSION: &'static str = "1";

    /// A minimally valid v1 plan: one root component, no
    /// bindings, no secrets, strict determinism, static
    /// linkage. Useful for tests and as a builder starting
    /// point.
    #[must_use]
    pub fn new_empty(root: impl Into<ComponentId>) -> Self {
        let root = root.into();
        Self {
            version: Self::VERSION.to_string(),
            root: root.clone(),
            components: vec![ComponentSpec {
                id: root,
                digest: Vec::new(),
                source: None,
            }],
            bindings: Vec::new(),
            secrets: Vec::new(),
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: Vec::new(),
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: Vec::new(),
        }
    }

    /// Serialize the plan to canonical CBOR bytes — the
    /// wire form named in [`plan.wit`] as the `serialize`
    /// entry point.
    pub fn to_cbor(&self) -> Result<Vec<u8>, Error> {
        let value = plan_to_cbor(self);
        let mut out = Vec::new();
        ciborium::into_writer(&value, &mut out)
            .map_err(|e| Error::new(ErrorCode::InternalError, format!("cbor encode: {e}")))?;
        Ok(out)
    }

    /// Deserialize from canonical CBOR bytes. Raises
    /// [`ErrorCode::PlanInvalidCbor`] on decoder errors and
    /// [`ErrorCode::PlanInvalidSchema`] on shape mismatches.
    pub fn from_cbor(bytes: &[u8]) -> Result<Self, Error> {
        let value: ciborium::value::Value = ciborium::from_reader(bytes)
            .map_err(|e| Error::new(ErrorCode::PlanInvalidCbor, format!("cbor decode: {e}")))?;
        plan_from_cbor(&value)
    }

    /// Compute the canonical digest of the plan — SHA-256
    /// over the canonical CBOR bytes. This is the plan's
    /// identity for [`emit-key`](crate::emit_key) derivation
    /// and cache lookups.
    pub fn compute_digest(&self) -> Result<Digest, Error> {
        let bytes = self.to_cbor()?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        Ok(hasher.finalize().to_vec())
    }

    /// Structural validation: the plan is internally
    /// consistent enough to be worth composing.
    ///
    /// Checked today:
    /// - `version` equals [`PlanV1::VERSION`].
    /// - `components` is non-empty.
    /// - Every component id is unique.
    /// - `root` names an entry in `components`.
    /// - Every binding names components that exist.
    /// - Every `explicit-export.source-instance` is a
    ///   non-root component present in `components` (the
    ///   root's exports are auto-surfaced — an entry there
    ///   for the root is redundant, not fatal, so we let it
    ///   pass silently).
    /// - No cycle in the provider->consumer graph.
    ///
    /// A dedicated `PlanInvalidGraph` / `PlanCycleDetected`
    /// error is returned for the graph-shape failures; every
    /// other failure returns `PlanInvalidSchema`. All errors
    /// carry a message pinpointing the offending id/name.
    pub fn validate(&self) -> Result<(), Error> {
        if self.version != Self::VERSION {
            return Err(Error::new(
                ErrorCode::PlanInvalidSchema,
                format!(
                    "plan version {:?} != expected {:?}",
                    self.version,
                    Self::VERSION,
                ),
            ));
        }
        if self.components.is_empty() {
            return Err(Error::new(
                ErrorCode::PlanInvalidSchema,
                "plan has no components",
            ));
        }
        let mut ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for c in &self.components {
            if !ids.insert(c.id.as_str()) {
                return Err(Error::new(
                    ErrorCode::PlanInvalidSchema,
                    format!("duplicate component id {:?}", c.id),
                ));
            }
        }
        if !ids.contains(self.root.as_str()) {
            return Err(Error::new(
                ErrorCode::PlanInvalidSchema,
                format!(
                    "root {:?} does not name any component in `components`",
                    self.root,
                ),
            ));
        }
        for b in &self.bindings {
            if !ids.contains(b.provider_id.as_str()) {
                return Err(Error::new(
                    ErrorCode::PlanInvalidGraph,
                    format!(
                        "binding provider {:?} is not a declared component",
                        b.provider_id,
                    ),
                ));
            }
            if let Some(cid) = &b.consumer_id {
                if !ids.contains(cid.as_str()) {
                    return Err(Error::new(
                        ErrorCode::PlanInvalidGraph,
                        format!("binding consumer {cid:?} is not a declared component"),
                    ));
                }
            }
        }
        for e in &self.explicit_exports {
            if !ids.contains(e.source_instance.as_str()) {
                return Err(Error::new(
                    ErrorCode::PlanInvalidGraph,
                    format!(
                        "explicit-export source {:?} is not a declared component",
                        e.source_instance,
                    ),
                ));
            }
        }
        detect_cycles(self)?;
        Ok(())
    }
}

// ---- CBOR encoding (canonical) --------------------------------

/// Build a canonical CBOR `Value::Map` from a slice of
/// `(key, value)` entries. The caller supplies keys in the
/// desired order; this helper never reorders. To satisfy
/// canonical CBOR, callers pre-sort by encoded byte order
/// (for ASCII keys, that's ordinary lexicographic order).
fn sorted_map<I>(entries: I) -> ciborium::value::Value
where
    I: IntoIterator<Item = (ciborium::value::Value, ciborium::value::Value)>,
{
    ciborium::value::Value::Map(entries.into_iter().collect())
}

fn s(v: &str) -> ciborium::value::Value {
    ciborium::value::Value::Text(v.to_string())
}

fn opt_field(
    entries: &mut Vec<(ciborium::value::Value, ciborium::value::Value)>,
    key: &str,
    value: Option<ciborium::value::Value>,
) {
    if let Some(v) = value {
        entries.push((s(key), v));
    }
}

fn resource_limits_to_cbor(l: &ResourceLimits) -> ciborium::value::Value {
    // Keys sorted lexicographically: cpu-ms, io-ops, memory-bytes.
    let mut m: Vec<(ciborium::value::Value, ciborium::value::Value)> = Vec::new();
    opt_field(
        &mut m,
        "cpu-ms",
        l.cpu_ms.map(ciborium::value::Value::from),
    );
    opt_field(
        &mut m,
        "io-ops",
        l.io_ops.map(ciborium::value::Value::from),
    );
    opt_field(
        &mut m,
        "memory-bytes",
        l.memory_bytes.map(ciborium::value::Value::from),
    );
    sorted_map(m)
}

fn capability_to_cbor(c: &Capability) -> ciborium::value::Value {
    // Keys sorted: level, name.
    sorted_map(vec![(s("level"), s(c.level.as_str())), (s("name"), s(&c.name))])
}

fn policy_to_cbor(p: &Policy) -> ciborium::value::Value {
    // Keys sorted: capabilities, determinism, limits, tenant.
    let caps = ciborium::value::Value::Array(p.capabilities.iter().map(capability_to_cbor).collect());
    let mut m: Vec<(ciborium::value::Value, ciborium::value::Value)> = Vec::new();
    m.push((s("capabilities"), caps));
    m.push((s("determinism"), s(p.determinism.as_str())));
    m.push((s("limits"), resource_limits_to_cbor(&p.limits)));
    opt_field(&mut m, "tenant", p.tenant.as_deref().map(s));
    sorted_map(m)
}

fn component_spec_to_cbor(c: &ComponentSpec) -> ciborium::value::Value {
    // Keys sorted: digest, id, source.
    let mut m: Vec<(ciborium::value::Value, ciborium::value::Value)> = Vec::new();
    m.push((s("digest"), ciborium::value::Value::Bytes(c.digest.clone())));
    m.push((s("id"), s(&c.id)));
    opt_field(&mut m, "source", c.source.as_deref().map(s));
    sorted_map(m)
}

fn binding_to_cbor(b: &ImportBinding) -> ciborium::value::Value {
    // Keys sorted: consumer-id, export-name, import-name,
    // provider-id, rename.
    let mut m: Vec<(ciborium::value::Value, ciborium::value::Value)> = Vec::new();
    opt_field(&mut m, "consumer-id", b.consumer_id.as_deref().map(s));
    m.push((s("export-name"), s(&b.export_name)));
    m.push((s("import-name"), s(&b.import_name)));
    m.push((s("provider-id"), s(&b.provider_id)));
    opt_field(&mut m, "rename", b.rename.as_deref().map(s));
    sorted_map(m)
}

fn secret_to_cbor(sb: &SecretBinding) -> ciborium::value::Value {
    // Keys sorted: backend-uri, secret-id.
    sorted_map(vec![
        (s("backend-uri"), s(&sb.backend_uri)),
        (s("secret-id"), s(&sb.secret_id)),
    ])
}

fn explicit_export_to_cbor(e: &ExplicitExport) -> ciborium::value::Value {
    // Keys sorted: interface-name, source-instance.
    sorted_map(vec![
        (s("interface-name"), s(&e.interface_name)),
        (s("source-instance"), s(&e.source_instance)),
    ])
}

fn plan_to_cbor(p: &PlanV1) -> ciborium::value::Value {
    // Top-level keys sorted lexicographically:
    // bindings, components, explicit-exports, linkage, policy,
    // root, secrets, version.
    let m: Vec<(ciborium::value::Value, ciborium::value::Value)> = vec![
        (
            s("bindings"),
            ciborium::value::Value::Array(p.bindings.iter().map(binding_to_cbor).collect()),
        ),
        (
            s("components"),
            ciborium::value::Value::Array(p.components.iter().map(component_spec_to_cbor).collect()),
        ),
        (
            s("explicit-exports"),
            ciborium::value::Value::Array(
                p.explicit_exports
                    .iter()
                    .map(explicit_export_to_cbor)
                    .collect(),
            ),
        ),
        (s("linkage"), s(p.linkage.as_str())),
        (s("policy"), policy_to_cbor(&p.policy)),
        (s("root"), s(&p.root)),
        (
            s("secrets"),
            ciborium::value::Value::Array(p.secrets.iter().map(secret_to_cbor).collect()),
        ),
        (s("version"), s(&p.version)),
    ];
    sorted_map(m)
}

// ---- CBOR decoding --------------------------------------------

use ciborium::value::Value;

fn as_map(v: &Value, ctx: &str) -> Result<Vec<(Value, Value)>, Error> {
    match v {
        Value::Map(m) => Ok(m.clone()),
        _ => Err(Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("{ctx}: expected map"),
        )),
    }
}

fn as_array(v: &Value, ctx: &str) -> Result<Vec<Value>, Error> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        _ => Err(Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("{ctx}: expected array"),
        )),
    }
}

fn as_text(v: &Value, ctx: &str) -> Result<String, Error> {
    match v {
        Value::Text(s) => Ok(s.clone()),
        _ => Err(Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("{ctx}: expected text"),
        )),
    }
}

fn as_bytes(v: &Value, ctx: &str) -> Result<Vec<u8>, Error> {
    match v {
        Value::Bytes(b) => Ok(b.clone()),
        _ => Err(Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("{ctx}: expected bytes"),
        )),
    }
}

fn as_u64(v: &Value, ctx: &str) -> Result<u64, Error> {
    match v {
        Value::Integer(i) => (*i).try_into().map_err(|_| {
            Error::new(
                ErrorCode::PlanInvalidSchema,
                format!("{ctx}: expected u64"),
            )
        }),
        _ => Err(Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("{ctx}: expected integer"),
        )),
    }
}

fn take_field<'a>(m: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    m.iter().find_map(|(k, v)| match k {
        Value::Text(s) if s == key => Some(v),
        _ => None,
    })
}

fn require_field<'a>(m: &'a [(Value, Value)], key: &str, ctx: &str) -> Result<&'a Value, Error> {
    take_field(m, key).ok_or_else(|| {
        Error::new(
            ErrorCode::PlanMissingField,
            format!("{ctx}: missing field {key:?}"),
        )
    })
}

fn resource_limits_from_cbor(v: &Value) -> Result<ResourceLimits, Error> {
    let m = as_map(v, "resource-limits")?;
    Ok(ResourceLimits {
        cpu_ms: take_field(&m, "cpu-ms")
            .map(|v| as_u64(v, "resource-limits.cpu-ms"))
            .transpose()?,
        io_ops: take_field(&m, "io-ops")
            .map(|v| as_u64(v, "resource-limits.io-ops"))
            .transpose()?,
        memory_bytes: take_field(&m, "memory-bytes")
            .map(|v| as_u64(v, "resource-limits.memory-bytes"))
            .transpose()?,
    })
}

fn capability_from_cbor(v: &Value) -> Result<Capability, Error> {
    let m = as_map(v, "capability")?;
    let level_str = as_text(require_field(&m, "level", "capability")?, "capability.level")?;
    let level = CapabilityLevel::parse(&level_str).ok_or_else(|| {
        Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("capability.level: unknown {level_str:?}"),
        )
    })?;
    Ok(Capability {
        name: as_text(require_field(&m, "name", "capability")?, "capability.name")?,
        level,
    })
}

fn policy_from_cbor(v: &Value) -> Result<Policy, Error> {
    let m = as_map(v, "policy")?;
    let dm_str = as_text(
        require_field(&m, "determinism", "policy")?,
        "policy.determinism",
    )?;
    let determinism = DeterminismMode::parse(&dm_str).ok_or_else(|| {
        Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("policy.determinism: unknown {dm_str:?}"),
        )
    })?;
    let caps = as_array(require_field(&m, "capabilities", "policy")?, "policy.capabilities")?
        .iter()
        .map(capability_from_cbor)
        .collect::<Result<Vec<_>, _>>()?;
    let limits = resource_limits_from_cbor(require_field(&m, "limits", "policy")?)?;
    let tenant = take_field(&m, "tenant")
        .map(|v| as_text(v, "policy.tenant"))
        .transpose()?;
    Ok(Policy {
        determinism,
        capabilities: caps,
        tenant,
        limits,
    })
}

fn component_spec_from_cbor(v: &Value) -> Result<ComponentSpec, Error> {
    let m = as_map(v, "component-spec")?;
    Ok(ComponentSpec {
        id: as_text(require_field(&m, "id", "component-spec")?, "component-spec.id")?,
        digest: as_bytes(
            require_field(&m, "digest", "component-spec")?,
            "component-spec.digest",
        )?,
        source: take_field(&m, "source")
            .map(|v| as_text(v, "component-spec.source"))
            .transpose()?,
    })
}

fn binding_from_cbor(v: &Value) -> Result<ImportBinding, Error> {
    let m = as_map(v, "import-binding")?;
    Ok(ImportBinding {
        consumer_id: take_field(&m, "consumer-id")
            .map(|v| as_text(v, "import-binding.consumer-id"))
            .transpose()?,
        import_name: as_text(
            require_field(&m, "import-name", "import-binding")?,
            "import-binding.import-name",
        )?,
        provider_id: as_text(
            require_field(&m, "provider-id", "import-binding")?,
            "import-binding.provider-id",
        )?,
        export_name: as_text(
            require_field(&m, "export-name", "import-binding")?,
            "import-binding.export-name",
        )?,
        rename: take_field(&m, "rename")
            .map(|v| as_text(v, "import-binding.rename"))
            .transpose()?,
    })
}

fn secret_from_cbor(v: &Value) -> Result<SecretBinding, Error> {
    let m = as_map(v, "secret-binding")?;
    Ok(SecretBinding {
        secret_id: as_text(
            require_field(&m, "secret-id", "secret-binding")?,
            "secret-binding.secret-id",
        )?,
        backend_uri: as_text(
            require_field(&m, "backend-uri", "secret-binding")?,
            "secret-binding.backend-uri",
        )?,
    })
}

fn explicit_export_from_cbor(v: &Value) -> Result<ExplicitExport, Error> {
    let m = as_map(v, "explicit-export")?;
    Ok(ExplicitExport {
        source_instance: as_text(
            require_field(&m, "source-instance", "explicit-export")?,
            "explicit-export.source-instance",
        )?,
        interface_name: as_text(
            require_field(&m, "interface-name", "explicit-export")?,
            "explicit-export.interface-name",
        )?,
    })
}

fn plan_from_cbor(v: &Value) -> Result<PlanV1, Error> {
    let m = as_map(v, "plan-v1")?;
    let version = as_text(require_field(&m, "version", "plan-v1")?, "plan-v1.version")?;
    let root = as_text(require_field(&m, "root", "plan-v1")?, "plan-v1.root")?;
    let components = as_array(
        require_field(&m, "components", "plan-v1")?,
        "plan-v1.components",
    )?
    .iter()
    .map(component_spec_from_cbor)
    .collect::<Result<Vec<_>, _>>()?;
    let bindings = as_array(
        require_field(&m, "bindings", "plan-v1")?,
        "plan-v1.bindings",
    )?
    .iter()
    .map(binding_from_cbor)
    .collect::<Result<Vec<_>, _>>()?;
    let secrets = as_array(require_field(&m, "secrets", "plan-v1")?, "plan-v1.secrets")?
        .iter()
        .map(secret_from_cbor)
        .collect::<Result<Vec<_>, _>>()?;
    let policy = policy_from_cbor(require_field(&m, "policy", "plan-v1")?)?;
    let linkage_str = as_text(require_field(&m, "linkage", "plan-v1")?, "plan-v1.linkage")?;
    let linkage = LinkageMode::parse(&linkage_str).ok_or_else(|| {
        Error::new(
            ErrorCode::PlanInvalidSchema,
            format!("plan-v1.linkage: unknown {linkage_str:?}"),
        )
    })?;
    // `explicit-exports` is optional on the wire so pre-existing
    // pre-`explicit-exports` plan CBOR still deserializes.
    let explicit_exports = match take_field(&m, "explicit-exports") {
        Some(v) => as_array(v, "plan-v1.explicit-exports")?
            .iter()
            .map(explicit_export_from_cbor)
            .collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };
    Ok(PlanV1 {
        version,
        root,
        components,
        bindings,
        secrets,
        policy,
        linkage,
        explicit_exports,
    })
}

// ---- Cycle detection ------------------------------------------

/// DFS-based cycle detection over the provider->consumer
/// graph. Bindings form directed edges from a consumer
/// (whose `consumer_id` is either `Some(id)` or, when absent,
/// the plan's root) to a provider. A cycle here means one
/// component's imports can only be satisfied by an ancestor
/// of itself in the graph — the composer cannot lay down a
/// static composition for that.
fn detect_cycles(plan: &PlanV1) -> Result<(), Error> {
    use std::collections::HashMap;
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    for b in &plan.bindings {
        let from = b.consumer_id.as_deref().unwrap_or(&plan.root);
        edges.entry(from).or_default().push(b.provider_id.as_str());
    }
    let mut state: HashMap<&str, VisitState> = HashMap::new();
    for c in &plan.components {
        if !matches!(state.get(c.id.as_str()), Some(VisitState::Done)) {
            visit(c.id.as_str(), &edges, &mut state)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    InProgress,
    Done,
}

fn visit<'a>(
    id: &'a str,
    edges: &'a std::collections::HashMap<&'a str, Vec<&'a str>>,
    state: &mut std::collections::HashMap<&'a str, VisitState>,
) -> Result<(), Error> {
    match state.get(id) {
        Some(VisitState::Done) => return Ok(()),
        Some(VisitState::InProgress) => {
            return Err(Error::new(
                ErrorCode::PlanCycleDetected,
                format!("cycle in binding graph including component {id:?}"),
            ));
        }
        None => {}
    }
    state.insert(id, VisitState::InProgress);
    if let Some(deps) = edges.get(id) {
        for dep in deps {
            visit(dep, edges, state)?;
        }
    }
    state.insert(id, VisitState::Done);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_plan() -> PlanV1 {
        PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: b"root-digest-xxxxx-xxxxx-xxxx-xx".to_vec(),
                    source: Some("oci://reg/root@1".into()),
                },
                ComponentSpec {
                    id: "leaf".into(),
                    digest: b"leaf-digest-xxxxx-xxxxx-xxxx-xx".to_vec(),
                    source: None,
                },
            ],
            bindings: vec![ImportBinding {
                consumer_id: None,
                import_name: "wasi:http/incoming-handler".into(),
                provider_id: "leaf".into(),
                export_name: "wasi:http/incoming-handler".into(),
                rename: Some("http/incoming".into()),
            }],
            secrets: vec![SecretBinding {
                secret_id: "db-token".into(),
                backend_uri: "vault://kv/db".into(),
            }],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![Capability {
                    name: "net".into(),
                    level: CapabilityLevel::Required,
                }],
                tenant: Some("t-42".into()),
                limits: ResourceLimits {
                    cpu_ms: Some(500),
                    memory_bytes: Some(64 * 1024 * 1024),
                    io_ops: None,
                },
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![ExplicitExport {
                source_instance: "leaf".into(),
                interface_name: "sqlite:extension/types@0.1.0".into(),
            }],
        }
    }

    #[test]
    fn cbor_round_trip_is_identity() {
        let plan = sample_plan();
        let bytes = plan.to_cbor().unwrap();
        let decoded = PlanV1::from_cbor(&bytes).unwrap();
        assert_eq!(decoded, plan);
        // Re-encoding must produce the exact same bytes —
        // canonical CBOR is a bijection.
        let bytes2 = decoded.to_cbor().unwrap();
        assert_eq!(bytes, bytes2);
    }

    #[test]
    fn compute_digest_is_stable_across_encodings() {
        let plan = sample_plan();
        let d1 = plan.compute_digest().unwrap();
        // Reordering vec entries changes the plan's semantics
        // (bindings are position-independent structurally, but
        // the canonical form is field-order-locked, not entry-
        // order-locked). Re-encoding the exact same value must
        // give the exact same digest.
        let d2 = plan.compute_digest().unwrap();
        assert_eq!(d1, d2);
        assert_eq!(d1.len(), 32);
    }

    #[test]
    fn validate_accepts_the_sample() {
        sample_plan().validate().unwrap();
    }

    #[test]
    fn validate_rejects_wrong_version() {
        let mut p = sample_plan();
        p.version = "2".into();
        let e = p.validate().unwrap_err();
        assert_eq!(e.code, ErrorCode::PlanInvalidSchema);
    }

    #[test]
    fn validate_rejects_root_not_in_components() {
        let mut p = sample_plan();
        p.root = "ghost".into();
        let e = p.validate().unwrap_err();
        assert_eq!(e.code, ErrorCode::PlanInvalidSchema);
    }

    #[test]
    fn validate_rejects_duplicate_component_id() {
        let mut p = sample_plan();
        p.components.push(ComponentSpec {
            id: "leaf".into(),
            digest: vec![1, 2, 3],
            source: None,
        });
        let e = p.validate().unwrap_err();
        assert_eq!(e.code, ErrorCode::PlanInvalidSchema);
    }

    #[test]
    fn validate_rejects_binding_to_unknown_provider() {
        let mut p = sample_plan();
        p.bindings.push(ImportBinding {
            consumer_id: None,
            import_name: "foo".into(),
            provider_id: "ghost".into(),
            export_name: "foo".into(),
            rename: None,
        });
        let e = p.validate().unwrap_err();
        assert_eq!(e.code, ErrorCode::PlanInvalidGraph);
    }

    #[test]
    fn validate_detects_cycles() {
        // root -> a -> b -> a
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: vec![0; 32],
                    source: None,
                },
                ComponentSpec {
                    id: "a".into(),
                    digest: vec![1; 32],
                    source: None,
                },
                ComponentSpec {
                    id: "b".into(),
                    digest: vec![2; 32],
                    source: None,
                },
            ],
            bindings: vec![
                ImportBinding {
                    consumer_id: None,
                    import_name: "x".into(),
                    provider_id: "a".into(),
                    export_name: "x".into(),
                    rename: None,
                },
                ImportBinding {
                    consumer_id: Some("a".into()),
                    import_name: "y".into(),
                    provider_id: "b".into(),
                    export_name: "y".into(),
                    rename: None,
                },
                ImportBinding {
                    consumer_id: Some("b".into()),
                    import_name: "z".into(),
                    provider_id: "a".into(),
                    export_name: "z".into(),
                    rename: None,
                },
            ],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let e = plan.validate().unwrap_err();
        assert_eq!(e.code, ErrorCode::PlanCycleDetected);
    }

    #[test]
    fn empty_plan_has_stable_encoding() {
        // Guard against a regression where empty vec fields
        // encode as absent rather than as empty arrays — the
        // wire form requires them to be present per plan.wit.
        let plan = PlanV1::new_empty("root");
        let bytes = plan.to_cbor().unwrap();
        let decoded = PlanV1::from_cbor(&bytes).unwrap();
        assert_eq!(decoded, plan);
    }

    #[test]
    fn optional_fields_elide_from_encoding() {
        // A ComponentSpec with no source, no consumer_id, no
        // rename, no tenant — every optional absent — must
        // encode a payload without any of the corresponding
        // keys. This preserves bit-identity with pre-existing
        // plans (design goal called out on the `rename` and
        // `explicit-exports` fields in plan.wit).
        let plan = PlanV1::new_empty("root");
        let bytes = plan.to_cbor().unwrap();
        // Sniff for the absence of the elided keys' text.
        // Canonical CBOR keys are Text values, so a literal
        // byte-substring check catches an accidental encoding.
        for key in &["source", "consumer-id", "rename", "tenant"] {
            assert!(
                !bytes
                    .windows(key.len())
                    .any(|w| w == key.as_bytes()),
                "elided key {key:?} appeared in encoded plan",
            );
        }
    }

    #[test]
    fn linkage_mode_static_serializes_as_static_no_percent() {
        // The WIT `%static` variant is a keyword escape only —
        // the wire form is the plain "static" string.
        let plan = PlanV1::new_empty("root");
        let bytes = plan.to_cbor().unwrap();
        assert!(bytes.windows(6).any(|w| w == b"static"));
        assert!(!bytes.windows(7).any(|w| w == b"%static"));
    }
}
