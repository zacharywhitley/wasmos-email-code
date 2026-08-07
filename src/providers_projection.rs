//! Task #21 — `wasmos.providers.discovered` SQL projection.
//!
//! Publishes the runtime-owned
//! [`wasmos_capability::ProviderRegistry`] carried on
//! [`crate::bootstrap::System`] as a read-only SQL table so operators
//! can `SELECT` the platform-crate / TPM / security-provider rows the
//! boot flow discovered at runtime — instead of only seeing them once
//! in the boot-log summary and then losing them.
//!
//! | Schema | Relation | SQL identifier |
//! |---|---|---|
//! | `wasmos.providers` | `discovered` | `"wasmos.providers.discovered"` |
//!
//! ## Grain
//!
//! One row per `(capability, provider)` pair recorded in the registry.
//! Providers that claim several capabilities show up as several rows
//! (one per primary [`wasmos_capability::CapabilityId`] the row was
//! registered under), matching the registry's own
//! `providers_for(&capability)` shape. No dedup: the runtime-side
//! [`crate::bootstrap::System::register_providers`] preserves the
//! caller's ordering and the underlying `ProviderRegistry::register`
//! is append-only.
//!
//! ## Columns
//!
//! Kept flat and untyped for the configuration bag — a provider's
//! `configuration` map lands as a single `configuration_json` string
//! column rather than one column per key. This keeps the schema
//! stable when a new platform crate stamps a new configuration key
//! into its rows; operators inspecting a row unwrap the JSON on the
//! consumer side.
//!
//! ## Cycle avoidance
//!
//! The module authors a `ProjectionProvider` that reads through a
//! shared `Arc<Mutex<ProviderRegistry>>`. Bootstrap owns the mutex
//! and hands the same handle to both the projection (registered on
//! the SqlService at boot) AND to downstream consumers that want to
//! register rows via [`crate::bootstrap::System::register_providers`].
//! The mutex is only ever locked briefly during `scan()` — the lock
//! is dropped before the returned `RowStream` is consumed by the
//! materializer.

use std::sync::{Arc, Mutex};

use wasmos_capability::ProviderRegistry;

use crate::projections::{
    ColumnDefinition, ColumnType, ProjectionError, ProjectionProvider, RelationDefinition,
    RelationKind, Row, RowStream, ScanRequest, SchemaDefinition, Value,
};

/// Schema name published by the discovered-providers projection.
pub const SCHEMA_PROVIDERS: &str = "wasmos.providers";
/// Relation name under [`SCHEMA_PROVIDERS`].
pub const RELATION_DISCOVERED: &str = "discovered";

/// Adapter that presents the shared runtime
/// [`ProviderRegistry`] as a [`ProjectionProvider`].
///
/// Construct via [`DiscoveredProvidersProjection::new`] at boot,
/// register on the boot-time
/// [`crate::sql::SqlService`] via `register_provider`, and hand the
/// same underlying `Arc<Mutex<ProviderRegistry>>` back to
/// [`crate::bootstrap::System`] so its
/// [`crate::bootstrap::System::register_providers`] mutator + this
/// scan path observe the same live catalogue.
pub struct DiscoveredProvidersProjection {
    registry: Arc<Mutex<ProviderRegistry>>,
}

impl std::fmt::Debug for DiscoveredProvidersProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoveredProvidersProjection")
            .field("registry", &"<Arc<Mutex<ProviderRegistry>>>")
            .finish()
    }
}

impl DiscoveredProvidersProjection {
    /// Wrap the shared registry handle for publication as a
    /// projection.
    #[must_use]
    pub fn new(registry: Arc<Mutex<ProviderRegistry>>) -> Self {
        Self { registry }
    }

    /// Materialize the current row set for the
    /// `wasmos.providers.discovered` relation.
    ///
    /// One row per `(capability, provider)` — walks
    /// `registry.capabilities()` in the registry's own BTreeMap
    /// ordering (alphabetical by capability id) and emits every
    /// [`wasmos_capability::Provider`] `providers_for(&cap)` returns,
    /// preserving insertion order within a capability.
    fn discovered_rows(&self) -> Result<Vec<Row>, ProjectionError> {
        let reg = self.registry.lock().map_err(poisoned)?;
        let mut rows = Vec::with_capacity(reg.len());
        for capability in reg.capabilities() {
            for provider in reg.providers_for(&capability) {
                rows.push(row_for(&capability, provider));
            }
        }
        Ok(rows)
    }
}

fn row_for(
    capability: &wasmos_capability::CapabilityId,
    provider: &wasmos_capability::Provider,
) -> Row {
    Row {
        columns: vec![
            Value::String(capability.as_str().to_string()),
            Value::String(provider.id.as_str().to_string()),
            Value::String(format!("{}", provider.provenance)),
            Value::String(trust_string(provider.trust)),
            Value::String(configuration_json(&provider.configuration)),
        ],
    }
}

/// Render the [`wasmos_capability::ProviderTrust`] bitset as a
/// comma-separated list of `TrustProperty::*` names — the human
/// readable form operators can grep in a SQL row without needing to
/// decode the u32 bits by hand. Empty trust set renders as `""`.
fn trust_string(trust: wasmos_capability::ProviderTrust) -> String {
    use wasmos_capability::TrustProperty;
    let candidates = [
        (TrustProperty::HardwareBacked, "hardware-backed"),
        (TrustProperty::ExtractableKey, "extractable-key"),
        (TrustProperty::NonExtractableKey, "non-extractable-key"),
        (TrustProperty::Attestable, "attestable"),
        (TrustProperty::Persistent, "persistent"),
        (TrustProperty::Ephemeral, "ephemeral"),
        (TrustProperty::SoftwareBacked, "software-backed"),
    ];
    let mut out = String::new();
    for (prop, name) in candidates {
        if trust.contains(prop) {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(name);
        }
    }
    out
}

/// Serialize the provider's configuration bag to a JSON object
/// string. Deterministic ordering — `BTreeMap` iterates keys in
/// sorted order — so a query planner cannot observe non-deterministic
/// row bytes.
///
/// Never fails: `serde_json::to_string` over a
/// `BTreeMap<String, String>` cannot error at runtime. On the
/// theoretical error path we return `"{}"` so the row still lands.
fn configuration_json(
    configuration: &std::collections::BTreeMap<String, String>,
) -> String {
    serde_json::to_string(configuration).unwrap_or_else(|_| "{}".to_string())
}

fn poisoned<T>(_e: std::sync::PoisonError<T>) -> ProjectionError {
    ProjectionError::Internal(
        "wasmos-runtime provider registry mutex poisoned \
         (a prior mutator panicked)"
            .into(),
    )
}

impl ProjectionProvider for DiscoveredProvidersProjection {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![SchemaDefinition {
            schema_name: SCHEMA_PROVIDERS.into(),
            relations: vec![RelationDefinition {
                relation_name: RELATION_DISCOVERED.into(),
                columns: vec![
                    ColumnDefinition::required("capability", ColumnType::String),
                    ColumnDefinition::required("provider_id", ColumnType::String),
                    ColumnDefinition::required("provenance", ColumnType::String),
                    ColumnDefinition::required("trust", ColumnType::String),
                    // JSON blob — the provider's `configuration`
                    // BTreeMap serialized as an object string. Kept
                    // as `String` (not a hypothetical `Json` column
                    // type) so both engines materialize it into
                    // ordinary TEXT storage, matching the
                    // capability-authority `constraints` column
                    // convention.
                    ColumnDefinition::required(
                        "configuration_json",
                        ColumnType::String,
                    ),
                ],
                kind: RelationKind::Snapshot,
            }],
        }]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        match (request.schema_name.as_str(), request.relation_name.as_str()) {
            (SCHEMA_PROVIDERS, RELATION_DISCOVERED) => Ok(RowStream {
                rows: self.discovered_rows()?,
            }),
            (schema, _) if schema != SCHEMA_PROVIDERS => {
                Err(ProjectionError::SchemaNotFound)
            }
            _ => Err(ProjectionError::RelationNotFound),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::{
        CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust,
        TrustProperty,
    };

    fn empty_scan() -> ScanRequest {
        ScanRequest {
            schema_name: SCHEMA_PROVIDERS.into(),
            relation_name: RELATION_DISCOVERED.into(),
            filter: None,
            limit: None,
            principal: "test".into(),
            capabilities: vec![],
        }
    }

    fn mk_provider(id: &str, cap: &str, provenance: ProviderProvenance) -> Provider {
        Provider::new(
            ProviderId::new(id).unwrap(),
            CapabilityId::new(cap).unwrap(),
            provenance,
        )
    }

    #[test]
    fn empty_registry_yields_zero_rows() {
        let reg = Arc::new(Mutex::new(ProviderRegistry::new()));
        let proj = DiscoveredProvidersProjection::new(reg);
        let out = proj.scan(&empty_scan()).expect("scan must succeed");
        assert!(out.rows.is_empty(), "empty registry must scan to zero rows");
    }

    #[test]
    fn schema_shape_is_stable() {
        let reg = Arc::new(Mutex::new(ProviderRegistry::new()));
        let proj = DiscoveredProvidersProjection::new(reg);
        let schemas = proj.schemas();
        assert_eq!(schemas.len(), 1);
        assert_eq!(schemas[0].schema_name, SCHEMA_PROVIDERS);
        assert_eq!(schemas[0].relations.len(), 1);
        let rel = &schemas[0].relations[0];
        assert_eq!(rel.relation_name, RELATION_DISCOVERED);
        assert_eq!(rel.kind, RelationKind::Snapshot);
        let cols: Vec<(&str, ColumnType, bool)> = rel
            .columns
            .iter()
            .map(|c| (c.column_name.as_str(), c.column_type, c.nullable))
            .collect();
        assert_eq!(
            cols,
            vec![
                ("capability", ColumnType::String, false),
                ("provider_id", ColumnType::String, false),
                ("provenance", ColumnType::String, false),
                ("trust", ColumnType::String, false),
                ("configuration_json", ColumnType::String, false),
            ]
        );
    }

    #[test]
    fn registered_rows_land_in_scan_output() {
        let reg = Arc::new(Mutex::new(ProviderRegistry::new()));
        let cap = CapabilityId::new("crypto.sign").unwrap();
        {
            let mut g = reg.lock().unwrap();
            g.register(
                mk_provider(
                    "citadel-tpm2",
                    "crypto.sign",
                    ProviderProvenance::HardwareBacked,
                )
                .with_trust(
                    ProviderTrust::only(TrustProperty::HardwareBacked)
                        .with(TrustProperty::NonExtractableKey),
                )
                .with_configuration("device", "/dev/tpmrm0"),
            );
            g.register(mk_provider(
                "software-fallback",
                "crypto.sign",
                ProviderProvenance::SoftwareFallback,
            ));
        }
        let proj = DiscoveredProvidersProjection::new(reg);
        let out = proj.scan(&empty_scan()).expect("scan must succeed");
        assert_eq!(
            out.rows.len(),
            2,
            "expected 2 rows for 2 providers under {}, got {}",
            cap.as_str(),
            out.rows.len(),
        );
        // Insertion order preserved within a capability — TPM first.
        match &out.rows[0].columns[1] {
            Value::String(s) => assert_eq!(s, "citadel-tpm2"),
            other => panic!("provider_id must be String, got {other:?}"),
        }
        match &out.rows[0].columns[2] {
            Value::String(s) => assert_eq!(s, "hardware-backed"),
            other => panic!("provenance must be String, got {other:?}"),
        }
        match &out.rows[0].columns[3] {
            Value::String(s) => {
                assert!(s.contains("hardware-backed"), "trust: {s}");
                assert!(s.contains("non-extractable-key"), "trust: {s}");
            }
            other => panic!("trust must be String, got {other:?}"),
        }
        match &out.rows[0].columns[4] {
            Value::String(s) => {
                assert!(s.contains("\"device\":\"/dev/tpmrm0\""), "cfg: {s}");
            }
            other => panic!("configuration_json must be String, got {other:?}"),
        }
        // Second row: software fallback with empty configuration bag.
        match &out.rows[1].columns[1] {
            Value::String(s) => assert_eq!(s, "software-fallback"),
            other => panic!("provider_id[1] must be String, got {other:?}"),
        }
        match &out.rows[1].columns[4] {
            Value::String(s) => assert_eq!(s, "{}"),
            other => panic!("configuration_json[1] must be String, got {other:?}"),
        }
    }

    #[test]
    fn unknown_schema_returns_schema_not_found() {
        let reg = Arc::new(Mutex::new(ProviderRegistry::new()));
        let proj = DiscoveredProvidersProjection::new(reg);
        let err = proj
            .scan(&ScanRequest {
                schema_name: "nope.nada".into(),
                relation_name: RELATION_DISCOVERED.into(),
                filter: None,
                limit: None,
                principal: "test".into(),
                capabilities: vec![],
            })
            .expect_err("must fail");
        assert_eq!(err, ProjectionError::SchemaNotFound);
    }

    #[test]
    fn unknown_relation_returns_relation_not_found() {
        let reg = Arc::new(Mutex::new(ProviderRegistry::new()));
        let proj = DiscoveredProvidersProjection::new(reg);
        let err = proj
            .scan(&ScanRequest {
                schema_name: SCHEMA_PROVIDERS.into(),
                relation_name: "not_a_real_relation".into(),
                filter: None,
                limit: None,
                principal: "test".into(),
                capabilities: vec![],
            })
            .expect_err("must fail");
        assert_eq!(err, ProjectionError::RelationNotFound);
    }

    #[test]
    fn provider_with_many_capabilities_yields_row_per_registered_capability() {
        // Same provider registered under two capabilities → two rows.
        // Matches the ProviderRegistry contract: "The same provider
        // (by `id`) can appear under several capabilities if it
        // claims several — Phase 5's resolver treats each row
        // independently."
        let reg = Arc::new(Mutex::new(ProviderRegistry::new()));
        {
            let mut g = reg.lock().unwrap();
            g.register(mk_provider(
                "citadel-tpm2",
                "crypto.sign",
                ProviderProvenance::HardwareBacked,
            ));
            g.register(mk_provider(
                "citadel-tpm2",
                "crypto.attestation",
                ProviderProvenance::HardwareBacked,
            ));
        }
        let proj = DiscoveredProvidersProjection::new(reg);
        let out = proj.scan(&empty_scan()).unwrap();
        assert_eq!(out.rows.len(), 2, "one row per (capability, provider)");
        // capabilities() returns BTreeMap key order — alphabetical.
        match &out.rows[0].columns[0] {
            Value::String(s) => assert_eq!(s, "crypto.attestation"),
            other => panic!("capability[0]: {other:?}"),
        }
        match &out.rows[1].columns[0] {
            Value::String(s) => assert_eq!(s, "crypto.sign"),
            other => panic!("capability[1]: {other:?}"),
        }
    }
}
