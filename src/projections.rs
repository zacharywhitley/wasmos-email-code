//! Native Rust `ProjectionProvider` — mirror of the
//! `wasmos:relational-projection/provider@1.0.0` WIT interface.
//!
//! Slice 3 of the SQL-system-interface arc. Ships the projection
//! shape and a first concrete provider ([`SystemProjections`])
//! backed by existing wasmos-runtime state. There is no SQL
//! execution engine yet — the SQL service that dispatches queries
//! to registered providers lands in slice 4, at which point the
//! bindgen! bridge to the WIT is a mechanical From/Into layer
//! atop these types.
//!
//! Types deliberately parallel the WIT (`Value` mirrors `value`,
//! `RelationKind` mirrors `relation-kind`, etc.). A projection
//! authored today against this trait can be re-exposed via the
//! WIT interface in slice 4 with no reshaping.
//!
//! Design notes:
//!
//! - Row-level authorization lives inside `scan()` — providers
//!   receive `principal` + `capabilities` in [`ScanRequest`] and
//!   filter accordingly. Slice 3 relations have no per-row auth
//!   yet (system-wide state), but the plumbing is in place for
//!   later per-tenant / per-owner filtering.
//! - Slice 3 returns whole batches from `scan()`. Cursor / stream
//!   semantics grow in slice 4 when the SQL service pumps for
//!   backpressure. The batch shape is a subset of a cursor's, so
//!   the eventual expansion is additive.
//! - `subscribe()` is defined for API symmetry but implementations
//!   MAY return [`ProjectionError::Unsupported`] until the event-
//!   log delivery machinery lands in slice 4+.

use std::collections::BTreeMap;

/// Cell value in a projected row. Mirrors the WIT `value` variant
/// exactly so slice 4's bindgen bridge is a `#[derive(...)]`-free
/// From/Into.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    S32(i32),
    S64(i64),
    F64(f64),
    String(String),
    Bytes(Vec<u8>),
    /// Nanoseconds since Unix epoch — matches
    /// `wasip2:host/primitives.clock-wall-now-ns`.
    TimestampNs(u64),
    /// Opaque JSON string. Used for columns whose shape is
    /// dynamic; SQL layer stores as TEXT and applies engine-
    /// native JSON functions where available.
    Json(String),
}

/// SQL-mappable primitive column types. Mirror of WIT `column-type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Bool,
    S32,
    S64,
    F64,
    String,
    Bytes,
    TimestampNs,
    Json,
}

/// Freshness / update-model semantics. Mirror of WIT `relation-kind`.
///
/// The query planner uses this to decide whether scan results can
/// be cached within a query, whether `subscribe()` yields events,
/// and how distributed-state metadata annotations apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationKind {
    /// Current-state view; each scan returns the authoritative
    /// current set.
    Snapshot,
    /// Append-only event log; rows never mutate.
    EventLog,
    /// Provider-maintained materialized view. Cacheable per the
    /// provider's freshness contract.
    MaterializedView,
}

/// One column's shape within a relation.
#[derive(Debug, Clone)]
pub struct ColumnDefinition {
    pub column_name: String,
    pub column_type: ColumnType,
    pub nullable: bool,
}

impl ColumnDefinition {
    /// Small helper — non-null column of the given name + type.
    pub fn required(name: &str, ty: ColumnType) -> Self {
        Self {
            column_name: name.into(),
            column_type: ty,
            nullable: false,
        }
    }

    /// Small helper — nullable column of the given name + type.
    pub fn nullable(name: &str, ty: ColumnType) -> Self {
        Self {
            column_name: name.into(),
            column_type: ty,
            nullable: true,
        }
    }
}

/// One relation this provider owns.
#[derive(Debug, Clone)]
pub struct RelationDefinition {
    pub relation_name: String,
    pub columns: Vec<ColumnDefinition>,
    pub kind: RelationKind,
}

/// One schema — a bag of relations under a common name.
#[derive(Debug, Clone)]
pub struct SchemaDefinition {
    pub schema_name: String,
    pub relations: Vec<RelationDefinition>,
}

/// One row in a projected relation.
#[derive(Debug, Clone)]
pub struct Row {
    pub columns: Vec<Value>,
}

/// Request the SQL service (slice 4) dispatches to a provider on
/// SELECT. `principal` + `capabilities` reach the provider so row-
/// level filtering can happen inside the provider where the auth
/// model is understood.
#[derive(Debug, Clone)]
pub struct ScanRequest {
    pub schema_name: String,
    pub relation_name: String,
    /// Opaque predicate expression the provider MAY push down.
    /// Providers that don't recognize a filter MUST return the full
    /// relation and let the SQL layer filter atop.
    pub filter: Option<String>,
    pub limit: Option<u64>,
    pub principal: String,
    pub capabilities: Vec<String>,
}

/// Batch of rows returned from `scan()`. Slice 3 shape; slice 4
/// upgrades to a cursor for backpressure without breaking the
/// batch API (a cursor is a superset).
#[derive(Debug, Clone)]
pub struct RowStream {
    pub rows: Vec<Row>,
}

/// Subscription request for event-log or materialized-view
/// relations.
#[derive(Debug, Clone)]
pub struct SubscriptionRequest {
    pub schema_name: String,
    pub relation_name: String,
    pub principal: String,
    pub capabilities: Vec<String>,
}

/// Opaque handle for an event subscription. Slice 4 wires delivery.
#[derive(Debug, Clone)]
pub struct EventStream {
    pub stream_id: String,
}

/// Failure taxonomy for provider calls. Mirror of WIT
/// `projection-error`.
#[derive(Debug, Clone, PartialEq)]
pub enum ProjectionError {
    SchemaNotFound,
    RelationNotFound,
    /// Principal lacks the capability the provider requires for this
    /// relation. Distinct from row-level filtering, which is
    /// invisible.
    Unauthorized,
    UnsupportedFilter(String),
    /// This provider doesn't support the requested op — used by
    /// `subscribe()` on snapshot relations, or `scan()` on write-
    /// only relations.
    Unsupported(String),
    Internal(String),
}

impl std::fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SchemaNotFound => write!(f, "schema not found"),
            Self::RelationNotFound => write!(f, "relation not found"),
            Self::Unauthorized => write!(f, "unauthorized"),
            Self::UnsupportedFilter(s) => write!(f, "unsupported filter: {s}"),
            Self::Unsupported(s) => write!(f, "unsupported: {s}"),
            Self::Internal(s) => write!(f, "internal: {s}"),
        }
    }
}

impl std::error::Error for ProjectionError {}

/// Native Rust trait mirroring the WIT `provider` interface. Every
/// subsystem that publishes state to the SQL catalog implements
/// this. Slice 4's bindgen bridge is a mechanical adapter around
/// it.
pub trait ProjectionProvider: Send + Sync {
    /// Declare every schema + relation this provider owns. Called
    /// once at catalog assembly time; not polled for schema drift
    /// within a boot.
    fn schemas(&self) -> Vec<SchemaDefinition>;

    /// Return current rows for the requested relation.
    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError>;

    /// Open a subscription. Default: unsupported. Providers with
    /// event-log or materialized-view relations override.
    fn subscribe(
        &self,
        _request: &SubscriptionRequest,
    ) -> Result<EventStream, ProjectionError> {
        Err(ProjectionError::Unsupported(
            "subscribe() not implemented by this provider".into(),
        ))
    }
}

// ---------------------------------------------------------------------
// SystemProjections — the first concrete provider.
// ---------------------------------------------------------------------

/// Provider for the `wasmos.system` and `wasmos.runtime` schemas,
/// plus a placeholder `wasmos.components.instances` that returns
/// an empty relation (real component tracking lands with the
/// component manager service).
///
/// State is captured at construction time so tests can inject
/// deterministic values. Real bootstrap-time construction populates
/// these from the boot record.
pub struct SystemProjections {
    system_id: String,
    boot_id: String,
    state: String,
    configuration_id: String,
    configuration_version: String,
    configuration_digest: String,
    runtime_provider: String,
    runtime_provider_version: String,
    wasmcm_provider: String,
    started_at_ns: u64,
    ready_at_ns: Option<u64>,
    degraded: bool,
    /// Feature name → (available, provider, detection method).
    /// Snapshot of what wasmos-runtime supports natively at boot.
    host_features: BTreeMap<String, HostFeature>,
    /// Populated by bootstrap with the configuration-provider
    /// discovery walk record (spec §7). Empty for direct
    /// SystemProjections::new construction where no discovery ran.
    discovery_attempts: Vec<ConfigurationAttemptRecord>,
    /// Populated by bootstrap with the selected configuration's
    /// provenance chain. Empty for direct construction and for
    /// recovery-mode boots.
    configuration_sources: Vec<ConfigurationSourceRecord>,
    /// Append-only per-boot event log. Populated by bootstrap.
    boot_events: Vec<BootEventRecord>,
}

#[derive(Debug, Clone)]
pub struct HostFeature {
    pub available: bool,
    pub provider: String,
    pub detection_method: String,
    pub details: String,
}

/// One row for `wasmos.configuration.attempts`. Mirrors the shape
/// bootstrap captures per DiscoveryAttempt without importing the
/// bootstrap type (avoids the projections → bootstrap → projections
/// circular dep — bootstrap constructs these at init time).
#[derive(Debug, Clone)]
pub struct ConfigurationAttemptRecord {
    /// 0-based position in the boot's discovery walk.
    pub attempt_index: u32,
    /// Stable slot label — `"env-path"`, `"hardcoded-default"`, etc.
    pub candidate: String,
    /// One of `"skipped"`, `"failed"`, `"selected"` — the outcome
    /// class the query planner can filter on cheaply.
    pub outcome_kind: String,
    /// Diagnostic detail for the outcome. Empty for `selected`;
    /// carries the skip reason or failure message otherwise.
    pub outcome_detail: String,
}

/// One row for `wasmos.configuration.sources`. Mirrors the shape
/// bootstrap captures per provenance record in the selected
/// configuration. Empty when discovery entered recovery mode.
#[derive(Debug, Clone)]
pub struct ConfigurationSourceRecord {
    pub source_id: String,
    pub source_type: String,
    pub source_reference: String,
    pub source_digest: String,
    pub priority: u32,
    /// Optional signer identity — populated for cryptographically
    /// signed configurations; `None` for local defaults +
    /// hardcoded fallbacks.
    pub signer: Option<String>,
}

/// One row for `wasmos.system.boot_events`. Append-only event log
/// covering the phases the bootstrap walked through.
///
/// Slice 7 captures a small fixed set (phase-0-start /
/// phase-4-discovery-complete / phase-8-published); the eventual
/// growth is per-phase multi-event logging as service graph
/// resolution and per-service init grow up. Adding events is a
/// pure `bootstrap::init()` change — no schema change here.
#[derive(Debug, Clone)]
pub struct BootEventRecord {
    /// Monotonic per-boot sequence number. Zero-indexed.
    pub sequence: u32,
    /// Nanoseconds since Unix epoch when the event was captured.
    pub timestamp_ns: u64,
    /// Which bootstrap phase emitted the event (`"phase-0"`,
    /// `"phase-4"`, `"phase-8"`, ...).
    pub phase: String,
    /// One of `"debug"`, `"info"`, `"warn"`, `"error"` — mirrors
    /// the `wasmos:bootstrap-host/diagnostics.bootstrap-log-level`
    /// enum's info-and-up levels (trace/debug flavors omitted since
    /// the initial capture set doesn't produce them).
    pub severity: String,
    /// Machine-readable code — `"config.discovery.selected"`,
    /// `"boot.record.published"`, etc. Stable for aggregation.
    pub event_code: String,
    /// Human-readable message. Diagnostic-only.
    pub message: String,
}

impl SystemProjections {
    /// Construct with explicit boot fields. Callers (bootstrap,
    /// tests) populate the record; the projection is a read-only
    /// view over it thereafter.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        system_id: impl Into<String>,
        boot_id: impl Into<String>,
        state: impl Into<String>,
        configuration_id: impl Into<String>,
        configuration_version: impl Into<String>,
        configuration_digest: impl Into<String>,
        runtime_provider: impl Into<String>,
        runtime_provider_version: impl Into<String>,
        wasmcm_provider: impl Into<String>,
        started_at_ns: u64,
        ready_at_ns: Option<u64>,
        degraded: bool,
    ) -> Self {
        Self {
            system_id: system_id.into(),
            boot_id: boot_id.into(),
            state: state.into(),
            configuration_id: configuration_id.into(),
            configuration_version: configuration_version.into(),
            configuration_digest: configuration_digest.into(),
            runtime_provider: runtime_provider.into(),
            runtime_provider_version: runtime_provider_version.into(),
            wasmcm_provider: wasmcm_provider.into(),
            started_at_ns,
            ready_at_ns,
            degraded,
            host_features: default_host_features(),
            discovery_attempts: Vec::new(),
            configuration_sources: Vec::new(),
            boot_events: Vec::new(),
        }
    }

    /// Attach the configuration-provider discovery walk record.
    /// Populates `wasmos.configuration.attempts` on next
    /// materialization.
    #[must_use]
    pub fn with_discovery_attempts(
        mut self,
        attempts: Vec<ConfigurationAttemptRecord>,
    ) -> Self {
        self.discovery_attempts = attempts;
        self
    }

    /// Attach the selected configuration's provenance chain.
    /// Populates `wasmos.configuration.sources`.
    #[must_use]
    pub fn with_configuration_sources(
        mut self,
        sources: Vec<ConfigurationSourceRecord>,
    ) -> Self {
        self.configuration_sources = sources;
        self
    }

    /// Attach the per-boot event log. Populates
    /// `wasmos.system.boot_events`.
    #[must_use]
    pub fn with_boot_events(mut self, events: Vec<BootEventRecord>) -> Self {
        self.boot_events = events;
        self
    }

    /// Convenience: capture "now" for `started_at_ns` and default
    /// most fields to sentinel values. Used by the first
    /// bootstrap-less construction path in slice 3 tests + demos.
    pub fn boot_snapshot(system_id: impl Into<String>, boot_id: impl Into<String>) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        Self::new(
            system_id,
            boot_id,
            "ready",
            "embedded-default",
            "1.0.0",
            "sha256:embedded-provider-slice2-stub",
            "wasmtime",
            env!("CARGO_PKG_VERSION"),
            "native",
            now,
            Some(now),
            false,
        )
    }

    /// Replace the host-features map. Tests use this to inject
    /// specific feature rows.
    pub fn with_host_features(
        mut self,
        features: BTreeMap<String, HostFeature>,
    ) -> Self {
        self.host_features = features;
        self
    }

    fn system_info_row(&self) -> Row {
        Row {
            columns: vec![
                Value::String(self.system_id.clone()),
                Value::String(self.boot_id.clone()),
                Value::String(self.state.clone()),
                Value::String(self.configuration_id.clone()),
                Value::String(self.configuration_version.clone()),
                Value::String(self.configuration_digest.clone()),
                Value::String(self.runtime_provider.clone()),
                Value::String(self.wasmcm_provider.clone()),
                Value::TimestampNs(self.started_at_ns),
                match self.ready_at_ns {
                    Some(v) => Value::TimestampNs(v),
                    None => Value::Null,
                },
                Value::Bool(self.degraded),
            ],
        }
    }

    fn runtime_providers_row(&self) -> Row {
        Row {
            columns: vec![
                Value::String("wasmtime".into()),
                Value::String("wasmtime".into()),
                Value::String(self.runtime_provider_version.clone()),
                Value::String("wasmtime".into()),
                Value::String("running".into()),
                Value::Bool(true),  // native_component_model
                Value::Bool(true),  // supports_aot
                Value::Bool(true),  // supports_runtime_compilation
            ],
        }
    }

    fn runtime_features_rows(&self) -> Vec<Row> {
        self.host_features
            .iter()
            .map(|(name, feat)| Row {
                columns: vec![
                    Value::String(name.clone()),
                    Value::Bool(feat.available),
                    Value::String(feat.provider.clone()),
                    Value::String(feat.detection_method.clone()),
                    Value::String(feat.details.clone()),
                ],
            })
            .collect()
    }

    fn configuration_attempts_rows(&self) -> Vec<Row> {
        self.discovery_attempts
            .iter()
            .map(|a| Row {
                columns: vec![
                    Value::S32(a.attempt_index as i32),
                    Value::String(a.candidate.clone()),
                    Value::String(a.outcome_kind.clone()),
                    Value::String(a.outcome_detail.clone()),
                ],
            })
            .collect()
    }

    fn configuration_sources_rows(&self) -> Vec<Row> {
        self.configuration_sources
            .iter()
            .map(|s| Row {
                columns: vec![
                    Value::String(s.source_id.clone()),
                    Value::String(s.source_type.clone()),
                    Value::String(s.source_reference.clone()),
                    Value::String(s.source_digest.clone()),
                    Value::S32(s.priority as i32),
                    match &s.signer {
                        Some(sig) => Value::String(sig.clone()),
                        None => Value::Null,
                    },
                ],
            })
            .collect()
    }

    fn boot_events_rows(&self) -> Vec<Row> {
        self.boot_events
            .iter()
            .map(|e| Row {
                columns: vec![
                    Value::S32(e.sequence as i32),
                    Value::TimestampNs(e.timestamp_ns),
                    Value::String(e.phase.clone()),
                    Value::String(e.severity.clone()),
                    Value::String(e.event_code.clone()),
                    Value::String(e.message.clone()),
                ],
            })
            .collect()
    }
}

/// Host-side feature catalog. Snapshot of what wasmos-runtime
/// supports natively at boot — separate from the guest-side
/// FEATURES list in adapter-wasmtime because these are HOST
/// capabilities (a native wasip2:host impl, native net-wait, etc.)
/// rather than what a guest adapter can lift into a portable
/// component model.
///
/// Growing this list is a slice-5+ concern once bootstrap actually
/// probes for runtime features rather than hardcoding them.
fn default_host_features() -> BTreeMap<String, HostFeature> {
    let mut m = BTreeMap::new();
    let known: &[(&str, &str, &str, &str)] = &[
        (
            "wasip2-host-primitives-native",
            "wasmos-runtime",
            "compile-time",
            "src/wasip2_host.rs — full 59-leaf native impl",
        ),
        (
            "wasmos-runtime-timers-native",
            "wasmos-runtime",
            "compile-time",
            "tokio::time::sleep via spawn_blocking",
        ),
        (
            "net-poll",
            "wasmos-runtime",
            "compile-time",
            "libc::poll on Unix; WSAPoll on Windows",
        ),
        (
            "net-wait",
            "wasmos-runtime",
            "compile-time",
            "tokio::io::unix::AsyncFd on Unix; fallback elsewhere",
        ),
        (
            "wasi-preview2",
            "wasmtime-wasi",
            "compile-time",
            "wasmtime_wasi::p2::add_to_linker_async",
        ),
        (
            "component-model",
            "wasmtime",
            "compile-time",
            "wasm_component_model=true",
        ),
        (
            "configuration-provider-resolver",
            "wasmos-runtime",
            "compile-time",
            "src/configuration.rs — slice 2",
        ),
    ];
    for (name, provider, method, details) in known {
        m.insert(
            (*name).to_string(),
            HostFeature {
                available: true,
                provider: (*provider).to_string(),
                detection_method: (*method).to_string(),
                details: (*details).to_string(),
            },
        );
    }
    m
}

impl ProjectionProvider for SystemProjections {
    fn schemas(&self) -> Vec<SchemaDefinition> {
        vec![
            SchemaDefinition {
                schema_name: "wasmos.system".into(),
                relations: vec![RelationDefinition {
                    relation_name: "info".into(),
                    columns: vec![
                        ColumnDefinition::required("system_id", ColumnType::String),
                        ColumnDefinition::required("boot_id", ColumnType::String),
                        ColumnDefinition::required("state", ColumnType::String),
                        ColumnDefinition::required("configuration_id", ColumnType::String),
                        ColumnDefinition::required("configuration_version", ColumnType::String),
                        ColumnDefinition::required("configuration_digest", ColumnType::String),
                        ColumnDefinition::required("runtime_provider", ColumnType::String),
                        ColumnDefinition::required("wasmcm_provider", ColumnType::String),
                        ColumnDefinition::required("started_at", ColumnType::TimestampNs),
                        ColumnDefinition::nullable("ready_at", ColumnType::TimestampNs),
                        ColumnDefinition::required("degraded", ColumnType::Bool),
                    ],
                    kind: RelationKind::Snapshot,
                }],
            },
            SchemaDefinition {
                schema_name: "wasmos.runtime".into(),
                relations: vec![
                    RelationDefinition {
                        relation_name: "providers".into(),
                        columns: vec![
                            ColumnDefinition::required("provider_id", ColumnType::String),
                            ColumnDefinition::required("provider_name", ColumnType::String),
                            ColumnDefinition::required("provider_version", ColumnType::String),
                            ColumnDefinition::required("engine_type", ColumnType::String),
                            ColumnDefinition::required("state", ColumnType::String),
                            ColumnDefinition::required(
                                "native_component_model",
                                ColumnType::Bool,
                            ),
                            ColumnDefinition::required("supports_aot", ColumnType::Bool),
                            ColumnDefinition::required(
                                "supports_runtime_compilation",
                                ColumnType::Bool,
                            ),
                        ],
                        kind: RelationKind::Snapshot,
                    },
                    RelationDefinition {
                        relation_name: "features".into(),
                        columns: vec![
                            ColumnDefinition::required("feature_name", ColumnType::String),
                            ColumnDefinition::required("available", ColumnType::Bool),
                            ColumnDefinition::required("provider_id", ColumnType::String),
                            ColumnDefinition::required("detection_method", ColumnType::String),
                            ColumnDefinition::required("details", ColumnType::String),
                        ],
                        kind: RelationKind::Snapshot,
                    },
                ],
            },
            SchemaDefinition {
                schema_name: "wasmos.components".into(),
                relations: vec![RelationDefinition {
                    relation_name: "instances".into(),
                    columns: vec![
                        ColumnDefinition::required("instance_id", ColumnType::String),
                        ColumnDefinition::required("component_id", ColumnType::String),
                        ColumnDefinition::required("state", ColumnType::String),
                        ColumnDefinition::required("runtime_provider_id", ColumnType::String),
                        ColumnDefinition::nullable("placement_id", ColumnType::String),
                        ColumnDefinition::required("owner_principal", ColumnType::String),
                        ColumnDefinition::required("created_at", ColumnType::TimestampNs),
                        ColumnDefinition::nullable("started_at", ColumnType::TimestampNs),
                        ColumnDefinition::nullable("stopped_at", ColumnType::TimestampNs),
                        ColumnDefinition::nullable("failure_reason", ColumnType::String),
                    ],
                    kind: RelationKind::Snapshot,
                }],
            },
            SchemaDefinition {
                schema_name: "wasmos.configuration".into(),
                relations: vec![
                    RelationDefinition {
                        relation_name: "attempts".into(),
                        columns: vec![
                            ColumnDefinition::required(
                                "attempt_index",
                                ColumnType::S32,
                            ),
                            ColumnDefinition::required("candidate", ColumnType::String),
                            ColumnDefinition::required(
                                "outcome_kind",
                                ColumnType::String,
                            ),
                            ColumnDefinition::required(
                                "outcome_detail",
                                ColumnType::String,
                            ),
                        ],
                        // Snapshot per boot — the walk finalizes
                        // before init() returns and never mutates
                        // afterward.
                        kind: RelationKind::Snapshot,
                    },
                    RelationDefinition {
                        relation_name: "sources".into(),
                        columns: vec![
                            ColumnDefinition::required("source_id", ColumnType::String),
                            ColumnDefinition::required(
                                "source_type",
                                ColumnType::String,
                            ),
                            ColumnDefinition::required(
                                "source_reference",
                                ColumnType::String,
                            ),
                            ColumnDefinition::required(
                                "source_digest",
                                ColumnType::String,
                            ),
                            ColumnDefinition::required("priority", ColumnType::S32),
                            ColumnDefinition::nullable("signer", ColumnType::String),
                        ],
                        kind: RelationKind::Snapshot,
                    },
                ],
            },
            SchemaDefinition {
                schema_name: "wasmos.system.events".into(),
                // Note: `wasmos.system.boot_events` in spec §16.1;
                // materialized here as its own schema so the SQLite
                // quoted-identifier maps cleanly to
                // "wasmos.system.events.boot_events". Callers that
                // want the flatter spec name query it as
                // "wasmos.system.events"."boot_events".
                relations: vec![RelationDefinition {
                    relation_name: "boot_events".into(),
                    columns: vec![
                        ColumnDefinition::required("sequence", ColumnType::S32),
                        ColumnDefinition::required("timestamp", ColumnType::TimestampNs),
                        ColumnDefinition::required("phase", ColumnType::String),
                        ColumnDefinition::required("severity", ColumnType::String),
                        ColumnDefinition::required("event_code", ColumnType::String),
                        ColumnDefinition::required("message", ColumnType::String),
                    ],
                    // Append-only per boot; slice-7 captures a small
                    // fixed set so within one boot the "log" is
                    // effectively frozen. Kind stays EventLog for
                    // when subscribe() delivery grows up.
                    kind: RelationKind::EventLog,
                }],
            },
        ]
    }

    fn scan(&self, request: &ScanRequest) -> Result<RowStream, ProjectionError> {
        // Slice 3 ignores filter + limit — the SQL layer will filter
        // atop. Providers that push down predicates grow this in
        // slice 4 as the planner learns to hand across structured
        // filter ASTs.
        match (request.schema_name.as_str(), request.relation_name.as_str()) {
            ("wasmos.system", "info") => Ok(RowStream {
                rows: vec![self.system_info_row()],
            }),
            ("wasmos.runtime", "providers") => Ok(RowStream {
                rows: vec![self.runtime_providers_row()],
            }),
            ("wasmos.runtime", "features") => Ok(RowStream {
                rows: self.runtime_features_rows(),
            }),
            // Empty relation — placeholder until the component
            // manager service publishes real instance state.
            ("wasmos.components", "instances") => Ok(RowStream { rows: Vec::new() }),
            ("wasmos.configuration", "attempts") => Ok(RowStream {
                rows: self.configuration_attempts_rows(),
            }),
            ("wasmos.configuration", "sources") => Ok(RowStream {
                rows: self.configuration_sources_rows(),
            }),
            ("wasmos.system.events", "boot_events") => Ok(RowStream {
                rows: self.boot_events_rows(),
            }),
            (schema, _) if !matches!(
                schema,
                "wasmos.system"
                    | "wasmos.system.events"
                    | "wasmos.runtime"
                    | "wasmos.components"
                    | "wasmos.configuration"
            ) =>
            {
                Err(ProjectionError::SchemaNotFound)
            }
            _ => Err(ProjectionError::RelationNotFound),
        }
    }
}
