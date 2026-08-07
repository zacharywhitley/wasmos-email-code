//! Native Rust `ProcedureProvider` — mirror of the
//! `wasmos:sql-procedure/provider@1.0.0` WIT interface.
//!
//! Slice 11 of the SQL-system-interface arc. Ships the CALL surface
//! and the trait real service crates will implement to publish
//! administrative operations (`CALL wasmos.components.start(...)`,
//! `CALL wasmos.capabilities.grant(...)`, etc.). Same pattern as
//! `ProjectionProvider` (still in `wasmos-runtime` for now — Phase 0
//! only extracted the procedure surface + the shared [`Value`] cell
//! type): the SqlService discovers registered providers, aggregates
//! their procedures into one virtual catalog, and routes CALL
//! statements to the owning provider.
//!
//! Slice 11 wires the infrastructure end-to-end with ONE
//! demonstrating procedure — `CALL wasmos.system.refresh()` — that
//! lives as an intrinsic on the SqlService itself rather than as an
//! external provider. External providers land as real service crates
//! arrive (component manager, capability authority, scheduler);
//! each implements this trait and registers via
//! `SqlService::register_procedure_provider`.
//!
//! Types parallel the WIT so the eventual bindgen bridge is a
//! mechanical From/Into layer atop these.

use crate::cancel::CancelToken;
use crate::value::Value;

/// One procedure a provider exposes. Enumerated by the SqlService
/// at catalog assembly time.
#[derive(Debug, Clone)]
pub struct ProcedureDefinition {
    pub schema_name: String,
    pub procedure_name: String,
    pub parameters: Vec<ParameterDefinition>,
    pub returns: Option<ReturnShape>,
    /// Capability the caller must hold. Checked centrally by the
    /// SqlService BEFORE `invoke` is called; a provider MAY enforce
    /// additional domain-specific authorization but cannot weaken
    /// this. Slice 11 stub: capability check is present-but-permissive
    /// (accepts any principal); real authority lands with the
    /// capability service.
    pub required_capability: String,
    pub execution_class: ExecutionClass,
}

#[derive(Debug, Clone)]
pub struct ParameterDefinition {
    pub parameter_name: String,
    /// Typed parameter kind. ADR-0024 §S1 migrated this from
    /// an opaque `String` to the [`ParameterType`] enum. Existing
    /// call sites keep compiling via `impl From<&str> for
    /// ParameterType` (`"uuid".into()` still lands
    /// [`ParameterType::Uuid`]); unknown strings fall through to
    /// [`ParameterType::Text`] with a `log::warn!` so operators
    /// see drift without a hard fail.
    ///
    /// ADR-0024 §S3 layers central pre-invoke type-check on top
    /// of this shape; §S4 migrates every provider from string
    /// literals to enum variants; §S6 removes the string-to-enum
    /// bridge.
    pub parameter_type: ParameterType,
    pub required: bool,
}

/// Typed parameter kind — ADR-0024 §S1.
///
/// Nine arms mirror the strings Slice-11 providers pass today
/// (`"uuid"`, `"principal-ref"`, `"capability-id"`, `"text"`,
/// `"u32"`, `"u64"`, `"s64"`, `"bytes"`, `"bytes-or-path"`,
/// `"json"`). The `From<&str>` bridge lands the corresponding
/// variant; unknown strings fall through to
/// [`ParameterType::Text`] with a `log::warn!` (never a panic)
/// so a stray Slice-11-era provider still boots cleanly.
///
/// # Wire form
///
/// Serializes as a single kebab-case string (`"uuid"`,
/// `"capability-id"`, …) via serde `rename_all = "kebab-case"`.
/// The wire form is stable across S1→S6 — audit rows / catalog
/// projections / tooling that grep for `"parameter_type":
/// "uuid"` in JSON keep working.
///
/// # Non-exhaustive
///
/// `#[non_exhaustive]` so future additive arms (datetime,
/// duration, typed enum, schema-pinned JSON) do not break
/// downstream `match` — every consumer writes `_ =>
/// Err(InvalidArgument(...))` from the outset. See ADR-0024
/// §Non-goals for the deferred arm set.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ParameterType {
    /// UUID (RFC 9562) — wire form is `Value::String` carrying
    /// the canonical 8-4-4-4-12 hex OR `Value::Bytes` carrying
    /// the 16-byte binary form. ADR-0024 §S3 normalises both to
    /// `Uuid` before invoke.
    Uuid,
    /// String matching the ADR-0018 principal-ref grammar
    /// `<kind>:<id>` (kebab-case `PrincipalKind` slug).
    PrincipalRef,
    /// Capability id string per ADR-0012 grammar
    /// `<namespace>:<subsystem>/<action>[@<version>]`.
    CapabilityId,
    /// Free-form UTF-8 string. No structural constraint.
    Text,
    /// Unsigned 32-bit integer (`Value::S64` narrowed at S3
    /// central check).
    U32,
    /// Unsigned 64-bit integer.
    U64,
    /// Signed 64-bit integer.
    S64,
    /// Opaque bytes (`Value::Bytes` verbatim).
    Bytes,
    /// Bytes OR filesystem path — component-manager pattern for
    /// "wasm module inline or on disk". Wire form is
    /// `Value::Bytes` (inline) OR `Value::String` (path); S3
    /// central check accepts both without discrimination and
    /// the provider decides.
    BytesOrPath,
    /// Opaque JSON blob. Wire form is `Value::String` and MUST
    /// parse as JSON at S3 central check. Providers own schema
    /// validation; ADR-0024 §Non-goals defers schema pinning to
    /// a future `json-typed(schema-uri)` arm.
    Json,
}

impl ParameterType {
    /// Return the canonical kebab-case string form. Stable
    /// across the S1→S6 migration — external tooling that
    /// grep-matches on this string keeps working post-S6.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Uuid => "uuid",
            Self::PrincipalRef => "principal-ref",
            Self::CapabilityId => "capability-id",
            Self::Text => "text",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::S64 => "s64",
            Self::Bytes => "bytes",
            Self::BytesOrPath => "bytes-or-path",
            Self::Json => "json",
        }
    }
}

impl std::fmt::Display for ParameterType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for ParameterType {
    /// ADR-0024 §S1 migration bridge — parse the Slice-11 string
    /// form. Every string Slice-11 providers pass today
    /// (`"uuid"`, `"instance-id"`, `"component-id"`,
    /// `"policy-json"`, `"principal-ref"`, `"capability-id"`,
    /// `"bytes-or-path"`, `"string"`, `"u32"`) lands the
    /// corresponding variant.
    ///
    /// **Never panics.** Unknown strings fall through to
    /// [`ParameterType::Text`] with a `log::warn!` naming the
    /// stray string — operators see drift without a hard fail.
    /// The bridge deletes in ADR-0024 §S6 once every workspace
    /// provider declares typed variants directly.
    #[allow(clippy::match_same_arms)]
    fn from(s: &str) -> Self {
        match s {
            "uuid" => Self::Uuid,
            // ADR-0024 §Rationale — instance-id + component-id are
            // both UUIDs today; provider-side newtypes
            // (`InstanceId(Uuid)` / `ComponentId(Uuid)`) do the
            // Rust-layer discrimination and the WIT surface only
            // carries the wire shape.
            "instance-id" => Self::Uuid,
            "component-id" => Self::Uuid,
            "principal-ref" => Self::PrincipalRef,
            "capability-id" => Self::CapabilityId,
            "text" => Self::Text,
            // Slice-11 called it "string" — renamed to "text" in
            // S1 because `string` collides with a WIT
            // reserved-adjacent identifier in wit-parser 0.220+
            // (see ADR-0024 §Rationale).
            "string" => Self::Text,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "s64" => Self::S64,
            "bytes" => Self::Bytes,
            "bytes-or-path" => Self::BytesOrPath,
            "json" => Self::Json,
            // Slice-11's `policy-json` was JSON with implicit
            // "policy" schema intent the provider validated; the
            // ADR-0024 shape is opaque `json` with the provider
            // still owning schema.
            "policy-json" => Self::Json,
            other => {
                log::warn!(
                    "ParameterType::from(&str): unknown Slice-11 parameter-type string {other:?}; \
                     falling back to Text. See ADR-0024 for the migration; if the string is \
                     load-bearing, add an arm to ParameterType or migrate the callsite to a typed variant."
                );
                Self::Text
            }
        }
    }
}

impl From<String> for ParameterType {
    fn from(s: String) -> Self {
        Self::from(s.as_str())
    }
}

impl From<ParameterType> for String {
    fn from(t: ParameterType) -> Self {
        t.as_str().to_string()
    }
}

impl From<&ParameterType> for String {
    fn from(t: &ParameterType) -> Self {
        t.as_str().to_string()
    }
}

#[derive(Debug, Clone)]
pub struct ReturnShape {
    /// `"void"`, `"scalar"`, `"table"`, `"workflow-id"`, or
    /// `"operation-id"`. The SqlService uses this to shape the
    /// result set it returns.
    pub shape_kind: String,
}

/// Transactional class of the operation. Mirror of the WIT
/// `execution-class` enum. Determines how the SQL layer surfaces
/// retry, ID assignment, and result timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionClass {
    /// Operation commits entirely within one transactional
    /// authority. SQL transaction rollback rolls the operation back.
    Atomic,
    /// Operation may be retried safely using an `operation-id`.
    /// Non-atomic but safe to repeat.
    Idempotent,
    /// Operation executes as a durable multi-step workflow. SQL
    /// returns a workflow-id immediately; caller polls
    /// `wasmos.workflows.workflows` for progress.
    Workflow,
    /// Operation may partially complete. Result carries detailed
    /// per-step outcomes.
    BestEffort,
}

/// Context the SqlService passes to every `invoke` call. The
/// principal + capabilities snapshot is the same one used for the
/// central authorization check.
#[derive(Debug, Clone, Default)]
pub struct InvocationContext {
    pub principal: String,
    pub capabilities: Vec<String>,
    /// Correlates the invocation with its audit records and any
    /// spawned workflow. Assigned by the SqlService.
    pub correlation_id: String,
    /// Client-supplied idempotency token for `idempotent`-class
    /// operations. Providers keyed on this MUST return the stored
    /// result for a repeated `operation-id` rather than re-executing.
    pub operation_id: Option<String>,
    /// Cooperative-cancellation signal for this invocation. Callees
    /// performing long-running work SHOULD poll
    /// [`CancelToken::is_cancelled`] between chunks and, on `true`,
    /// return promptly with an appropriate error state — the
    /// dispatcher boundary maps a raised token to a cancelled outcome
    /// regardless of what the callee returned.
    ///
    /// Never intentionally `None` in production — dispatchers mint a
    /// fresh token per invocation and register it with the
    /// cancellation registry before dispatching. Callers that use
    /// `Default` (tests, quick fixtures) get an un-raised standalone
    /// token; the cancel side is inert unless someone explicitly
    /// wires it up.
    pub cancel: CancelToken,
}

/// Result variants match the three common shapes: pure side effect
/// (`Void`), tabular data returned inline (`Rows`), and long-running
/// operations that returned a handle the caller polls separately
/// (`WorkflowId`).
#[derive(Debug, Clone)]
pub enum ProcedureResult {
    Void,
    Rows(Vec<Value>),
    WorkflowId(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProcedureError {
    NotFound,
    /// Provider-level authorization denied the call after the
    /// central capability check passed. Distinct from central-
    /// check failure.
    Unauthorized,
    InvalidArgument(String),
    /// Optimistic-lock or state-transition conflict; caller MAY
    /// retry after reading the current state.
    Conflict(String),
    Internal(String),
}

impl std::fmt::Display for ProcedureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "procedure not found"),
            Self::Unauthorized => write!(f, "unauthorized"),
            Self::InvalidArgument(s) => write!(f, "invalid argument: {s}"),
            Self::Conflict(s) => write!(f, "conflict: {s}"),
            Self::Internal(s) => write!(f, "internal: {s}"),
        }
    }
}

impl std::error::Error for ProcedureError {}

/// Interface each administrative service implements to publish its
/// procedures to the WasmOS SQL catalog. Same shape as
/// ProjectionProvider: the SqlService discovers, aggregates,
/// authorizes, dispatches — the provider owns semantics.
pub trait ProcedureProvider: Send + Sync {
    /// Declare every procedure this provider exposes. Called once
    /// at catalog assembly time.
    fn procedures(&self) -> Vec<ProcedureDefinition>;

    /// Execute a procedure. The SqlService has already authorized
    /// the call against the declared `required_capability`; the
    /// provider handles argument decoding, domain-specific
    /// authorization, and the underlying service call.
    fn invoke(
        &self,
        procedure: &str,
        arguments: &[Value],
        context: &InvocationContext,
    ) -> Result<ProcedureResult, ProcedureError>;
}

// ---------------------------------------------------------------------
// ADR-0024 §S1 tests — `ParameterType` enum + migration bridge.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests_parameter_type {
    use super::ParameterType;

    #[test]
    fn every_current_workspace_string_maps_to_a_variant() {
        // The nine strings surveyed in ADR-0024 §Context —
        // grep result for `parameter_type: "..."` across
        // crates/. Every one MUST land a specific variant, not
        // fall through to Text.
        let cases = [
            ("uuid", ParameterType::Uuid),
            ("capability-id", ParameterType::CapabilityId),
            // instance-id + component-id both alias to Uuid per
            // ADR-0024 §Rationale.
            ("instance-id", ParameterType::Uuid),
            ("component-id", ParameterType::Uuid),
            ("principal-ref", ParameterType::PrincipalRef),
            ("policy-json", ParameterType::Json),
            ("bytes-or-path", ParameterType::BytesOrPath),
            // Slice-11 "string" renames to Text per ADR-0024
            // §Rationale (WIT reserved-adjacent identifier).
            ("string", ParameterType::Text),
            ("u32", ParameterType::U32),
        ];
        for (input, expected) in cases {
            let actual: ParameterType = input.into();
            assert_eq!(
                actual, expected,
                "Slice-11 string {input:?} must map to {expected:?}, got {actual:?}"
            );
        }
    }

    #[test]
    fn as_str_and_from_str_round_trip_for_every_arm() {
        // Round-trip: canonical arm → as_str → From<&str> → same
        // arm. Guards against a future arm addition where the
        // as_str() form and the parse table drift.
        let arms = [
            ParameterType::Uuid,
            ParameterType::PrincipalRef,
            ParameterType::CapabilityId,
            ParameterType::Text,
            ParameterType::U32,
            ParameterType::U64,
            ParameterType::S64,
            ParameterType::Bytes,
            ParameterType::BytesOrPath,
            ParameterType::Json,
        ];
        for arm in arms {
            let s = arm.as_str();
            let parsed: ParameterType = s.into();
            assert_eq!(
                parsed, arm,
                "round-trip failed: {arm:?} → {s:?} → {parsed:?}"
            );
        }
    }

    #[test]
    fn unknown_string_falls_through_to_text_without_panicking() {
        // Migration guarantee: a Slice-11 provider passing an
        // unrecognised string boots cleanly — the field is
        // populated with Text and a warn-log fires. The warn is
        // best-effort visibility, not a correctness gate.
        let unknown: ParameterType = "definitely-not-a-real-type".into();
        assert_eq!(unknown, ParameterType::Text);

        // Empty string is the pathological case operators are
        // most likely to trip into (uninitialised default).
        let empty: ParameterType = "".into();
        assert_eq!(empty, ParameterType::Text);
    }

    #[test]
    fn display_matches_as_str() {
        assert_eq!(format!("{}", ParameterType::CapabilityId), "capability-id");
        assert_eq!(format!("{}", ParameterType::BytesOrPath), "bytes-or-path");
    }

    #[test]
    fn serde_wire_form_is_kebab_case_string() {
        // Downstream JSON consumers (audit rows, wasmosctl
        // pretty-print, catalog projections) must see the same
        // strings the Slice-11 field carried.
        let json = serde_json::to_string(&ParameterType::CapabilityId).unwrap();
        assert_eq!(json, "\"capability-id\"");

        let decoded: ParameterType = serde_json::from_str("\"uuid\"").unwrap();
        assert_eq!(decoded, ParameterType::Uuid);
    }
}
