//! Zero-argument WasmOS bootstrap — slice 5 of the
//! zero-arg-bootstrap-and-sql arc.
//!
//! Public entry point:
//!
//! ```no_run
//! # async fn demo() -> Result<(), wasmos_runtime::bootstrap::InitError> {
//! let system = wasmos_runtime::bootstrap::init().await?;
//! println!("wasmos booted: id={}, state={:?}", system.id(), system.state());
//! # Ok(())
//! # }
//! ```
//!
//! Slice 5 MVP scope:
//!
//! - Uses a hardcoded default `SystemConfiguration` inline; the
//!   full Phase-4 configuration-provider discovery walk (spec §7)
//!   lands in slice 6 alongside the recovery-mode fallback.
//! - Skips per-service graph resolution (spec §6.6-6.7) — the
//!   initial service set is fixed at compile time (SystemProjections
//!   registered with a SqlService). Real graph resolution lands
//!   once there are actual service crates to compose.
//! - Publishes the boot record via SystemProjections's captured
//!   fields, so `SELECT * FROM "wasmos.system.info"` reflects the
//!   `init()` boot.
//!
//! Existing embedders (`HostState::new()` + `caps::*(linker, ...)`
//! + `add_all_to_linker`) continue to work unchanged; this module
//! is additive scaffolding. The deprecation of the builder path is
//! a slice-6+ concern with its own migration story.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::projections::{ProjectionProvider, SystemProjections};
use crate::sql::{SqlError, SqlService};

/// Snapshot of the boot-record fields the `wasmos:bootstrap/types.
/// system-description` record carries. Owned Rust mirror so callers
/// don't depend on bindgen types.
#[derive(Debug, Clone)]
pub struct SystemDescription {
    pub system_id: String,
    pub configuration_id: String,
    pub configuration_version: String,
    pub active_profile: Option<String>,
    pub degraded: bool,
}

/// Lifecycle stage a `System` handle is in. Mirror of
/// `wasmos:bootstrap/types.system-state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemState {
    Bootstrapping,
    Ready,
    Degraded,
    Failed,
    ShuttingDown,
    Stopped,
}

/// Failure taxonomy for `init()`. Mirror of
/// `wasmos:bootstrap/types.init-error` variant arms.
#[derive(Debug)]
pub enum InitError {
    RuntimeUnavailable(String),
    BootstrapFeatureDetectionFailed(String),
    WasmcmBootstrapFailed(String),
    ConfigurationProviderNotFound,
    ConfigurationLoadFailed(String),
    ConfigurationInvalid(String),
    ServiceGraphResolutionFailed(String),
    ServiceInitializationFailed(String),
    PolicyDenied(String),
    InternalError(String),
}

impl std::fmt::Display for InitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RuntimeUnavailable(s) => write!(f, "runtime unavailable: {s}"),
            Self::BootstrapFeatureDetectionFailed(s) => {
                write!(f, "bootstrap feature detection failed: {s}")
            }
            Self::WasmcmBootstrapFailed(s) => write!(f, "wasmcm bootstrap failed: {s}"),
            Self::ConfigurationProviderNotFound => {
                write!(f, "configuration provider not found")
            }
            Self::ConfigurationLoadFailed(s) => {
                write!(f, "configuration load failed: {s}")
            }
            Self::ConfigurationInvalid(s) => write!(f, "configuration invalid: {s}"),
            Self::ServiceGraphResolutionFailed(s) => {
                write!(f, "service graph resolution failed: {s}")
            }
            Self::ServiceInitializationFailed(s) => {
                write!(f, "service initialization failed: {s}")
            }
            Self::PolicyDenied(s) => write!(f, "policy denied: {s}"),
            Self::InternalError(s) => write!(f, "internal error: {s}"),
        }
    }
}

impl std::error::Error for InitError {}

impl From<SqlError> for InitError {
    fn from(e: SqlError) -> Self {
        InitError::ServiceInitializationFailed(format!("sql service: {e}"))
    }
}

/// Live WasmOS instance handle. Owns the SqlService, projection
/// providers, and boot-record snapshot for the lifetime of the
/// system. Drop unwinds every service in reverse dependency order
/// (slice 5 has one service — the SqlService — so drop is trivial).
///
/// Slice 5 exposes the WIT-shaped accessors (`id`, `state`,
/// `description`) plus a native `sql()` view. Wiring the full
/// wasmos:bootstrap/types.system resource shape through wasmtime
/// bindgen lands when the bootstrap world gets a real WIT export
/// implementation in a later slice.
pub struct System {
    id: String,
    boot_id: String,
    state: SystemState,
    description: SystemDescription,
    sql: SqlService,
    // Registered providers held for referential stability — dropping
    // the System drops them too, so any SqlService references stay
    // valid until the whole handle goes away.
    #[allow(dead_code)]
    providers: Vec<Arc<dyn ProjectionProvider>>,
}

impl System {
    /// System id assigned during Phase 0. Stable for the lifetime
    /// of this handle.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Per-boot id — distinct from `system_id` when a system
    /// restarts (same identity, new boot).
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// Current lifecycle stage. Slice 5 goes straight to `Ready`
    /// on success — no in-flight `Bootstrapping` transition
    /// observable from the returned handle. `Degraded` /
    /// `ShuttingDown` / `Stopped` land when the config-provider
    /// discovery walk + graceful-shutdown path grow up.
    pub fn state(&self) -> SystemState {
        self.state
    }

    /// Immutable snapshot of the boot-record fields useful to a
    /// caller without SQL access.
    pub fn description(&self) -> &SystemDescription {
        &self.description
    }

    /// Native accessor to the SqlService — run SELECT / CALL through
    /// here. Not part of the WIT `system` resource; when the
    /// wasmos:sql/session interface grows a live connection factory
    /// off `system`, this bridges to it.
    pub fn sql(&self) -> &SqlService {
        &self.sql
    }
}

// ---------------------------------------------------------------------
// init() — the zero-argument entry point.
// ---------------------------------------------------------------------

/// Bring up a WasmOS instance. Zero arguments by design (spec §2-3);
/// every configuration knob is resolved behind this boundary.
///
/// Slice 5 boot sequence:
///
/// 1. Generate `system_id` + `boot_id`.
/// 2. Snapshot `started_at`.
/// 3. Build the hardcoded default `SystemConfiguration`. (Slice 6
///    will do the Phase-4 provider-discovery walk + provider
///    invocation here.)
/// 4. Construct `SystemProjections` from the boot fields.
/// 5. Construct `SqlService`, register the projections, refresh
///    materialization.
/// 6. Snapshot `ready_at`.
/// 7. Publish `SystemDescription`.
/// 8. Return `System`.
///
/// `async` for shape symmetry with the real bootstrap that will
/// call configuration-provider components (which are async imports).
/// Slice 5's implementation is synchronous internally.
pub async fn init() -> Result<System, InitError> {
    // Phase 0: bootstrap context — id assignment.
    let system_id = fresh_id("sys");
    let boot_id = fresh_id("boot");
    let started_at_ns = now_ns();

    // Phases 1-4 collapsed for slice 5. Hardcoded configuration
    // lives inline until the discovery walk lands.
    let configuration_id = "embedded-default".to_string();
    let configuration_version = "1.0.0".to_string();
    let configuration_digest = "sha256:embedded-provider-slice2-stub".to_string();
    let active_profile = Some("default".to_string());

    // Phase 6-7: build the initial service graph. Slice 5 has one
    // service: the SqlService, fronting SystemProjections.
    let projections = Arc::new(SystemProjections::new(
        system_id.clone(),
        boot_id.clone(),
        "ready",
        configuration_id.clone(),
        configuration_version.clone(),
        configuration_digest.clone(),
        "wasmtime",
        env!("CARGO_PKG_VERSION"),
        "native",
        started_at_ns,
        None, // ready_at populated after service graph is up
        false,
    )) as Arc<dyn ProjectionProvider>;

    let mut sql = SqlService::new()?;
    sql.register_provider(projections.clone());
    sql.refresh()?;

    // Phase 8: publish boot record.
    let ready_at_ns = now_ns();

    // Rebuild projections with ready_at populated so the SQL layer
    // reports the correct lifecycle timestamp. Cheap — the underlying
    // projection is a small struct, and refresh() re-materializes.
    let projections_with_ready = Arc::new(SystemProjections::new(
        system_id.clone(),
        boot_id.clone(),
        "ready",
        configuration_id.clone(),
        configuration_version.clone(),
        configuration_digest.clone(),
        "wasmtime",
        env!("CARGO_PKG_VERSION"),
        "native",
        started_at_ns,
        Some(ready_at_ns),
        false,
    )) as Arc<dyn ProjectionProvider>;
    let mut sql = SqlService::new()?;
    sql.register_provider(projections_with_ready.clone());
    sql.refresh()?;

    let description = SystemDescription {
        system_id: system_id.clone(),
        configuration_id,
        configuration_version,
        active_profile,
        degraded: false,
    };

    Ok(System {
        id: system_id,
        boot_id,
        state: SystemState::Ready,
        description,
        sql,
        providers: vec![projections, projections_with_ready],
    })
}

// ---------------------------------------------------------------------
// Small helpers — id + timestamp generation.
// ---------------------------------------------------------------------

/// Generate a per-boot id. Format: `<prefix>-<random hex>-<nanos>`.
/// Not a cryptographic identifier; slice 5+ can grow to UUIDs via
/// getrandom if a stable format is called for.
fn fresh_id(prefix: &str) -> String {
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    let rand_hex: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}-{rand_hex}-{}", now_ns())
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
