//! Trust / Integrity / Attestation Component.
//!
//! The authoritative model for measurement, signing, trust policy
//! evaluation, attestation reports, and machine-state lineage
//! chains.  Answers the question: **how does a WasmMachine prove
//! what it is, what it was assembled from, and what state it is
//! currently running from?**
//!
//! Also defines the disk snapshot format (structured bundle
//! manifest + segment descriptors) from the WasmMachine Snapshot
//! Subsystem v1 spec.
//!
//! ## Architectural position
//!
//! Sits across the full stack.  Consumed by the control plane
//! (validate/plan/launch/restore), the boot component (boot-ready
//! trust evidence), the state/snapshot/replay component (snapshot
//! and restore evidence), and the diagnostics/observability plane
//! (trust reports).
//!
//! ## §19 lock-ins
//!
//! * **§19.7** `boot::TrustState` stays per-artifact; this
//!   component operates at a higher level (whole specs, manifests,
//!   snapshots) and references artifact-level trust state during
//!   evaluation.
//! * **§19.8** Canonical serialization: sorted-key JSON via
//!   `serde_json::Value` re-serialization.
//! * **§19.9** Assembly plan measurement covers metadata only
//!   (resource map, capabilities, artifact digest references), not
//!   bulk artifact bytes.
//! * **§19.10** Signing: Ed25519 via `ed25519-dalek`, contingent
//!   on wasm32-wasip2 compile verification.  If it doesn't
//!   compile, signing is deferred to Phase 4.
//! * **§19.11** v1 is a Rust module (`trust/`), not a WIT export.
//! * **§19.12** `TRUST_SCHEMA_VERSION = 1`.
//! * **§17.1** Parent refs only; no full chain embedding.
//! * **§17.2** Single signature per envelope in v1.
//! * **§17.3** Input-log segmentation by snapshot boundary.
//! * **§17.4** Snapshots are the only runtime trust boundaries
//!   in v1.
//!
//! ## Phases
//!
//! 1. **Phase 1 — trust model core** (this commit): data types
//!    only.  [`MeasurementRecord`], [`TrustPolicy`],
//!    [`TrustDecision`], [`AttestationReport`], [`SignedEnvelope`],
//!    [`SnapshotManifest`], and all supporting types.
//! 2. **Phase 2** — trust policy evaluation engine + control
//!    plane integration points.
//! 3. **Phase 3** — attestation report construction + lineage
//!    chain walking.
//! 4. **Phase 4** — signing support (Ed25519 if wasip2-clean).
//! 5. **Phase 5** — input-log integrity chain + root generation.
//! 6. **Phase S1** — disk snapshot serialize/restore + atomic
//!    publish (quiesced snapshots only).
//! 7. **Phase S2** — storage overlay save/restore.
//! 8. **Phase S3** — verification + inspect tooling.
//! 9. **Phase S4** — optional snapshot signatures.

pub mod attestation;
pub mod canonicalize;
pub mod cpu_snapshot;
pub mod demo_manifest;
pub mod device_wrappers;
pub mod evaluate;
pub mod input_log_integrity;
pub mod measurement;
pub mod memory_snapshot;
pub mod policy;
pub mod report_builder;
pub mod serializable;
pub mod signing;
pub mod snapshot_disk;
pub mod snapshot_format;
pub mod tpm;
pub mod types;
pub mod verify;

pub use attestation::AttestationReport;
pub use canonicalize::{
    canonical_json, digest_json, digest_raw, extend_input_log_chain,
    measure_json, measure_raw, INPUT_LOG_CHAIN_SEED,
};
pub use cpu_snapshot::{
    load_cpu_state, save_cpu_state, CPU_SERIALIZATION_VERSION,
    CPU_SNAPSHOT_SIZE,
};
pub use evaluate::{evaluate, EvidenceSet};
pub use input_log_integrity::{
    InputLogIntegrityError, InputLogIntegrityManager,
};
pub use measurement::{
    InputLogChainEntry, InputLogIntegrityManifest, MeasurementRecord,
};
pub use memory_snapshot::{chunk_plan, load_memory_chunk, save_memory_chunk};
pub use policy::{SignatureRequirement, TrustDecision, TrustPolicy};
pub use report_builder::{ChainWalkResult, ChainWalker, ReportBuilder};
pub use serializable::{SnapshotSerializable, SnapshotSerializeError};
pub use signing::{SignatureEntry, SignedEnvelope};
pub use tpm::{
    extend_measurement_chain, NullTpmBackend, TpmBackend, TpmError,
    TpmQuote, TpmSignature,
};
pub use snapshot_disk::{
    DeviceSnapshotLoader, DeviceSnapshotWriter, DiskSnapshotManager,
    ParentChainEntry, ParentChainResult, SnapshotInspectReport,
    SnapshotVerifyReport,
};
pub use snapshot_format::{
    CpuSegmentRef, DeviceSegmentRef, DeviceSnapshotDescriptor,
    DiskSnapshotError, FirmwareRef, IntegrityRecord, MachineShapeDescriptor,
    MeasurementRefs, MemorySegmentRef, RuntimeInfo, SegmentIndex,
    SnapshotCreatePolicy, SnapshotFlags, SnapshotManifest, SnapshotRef,
    StorageSegmentRef, DEFAULT_MEMORY_CHUNK_BYTES,
};
pub use types::{
    CanonicalizationMethod, DigestAlgorithm, MeasuredObjectType,
    SignatureAlgorithm, SnapshotKind, StorageAttachmentMode, TrustOutcome,
    TRUST_SCHEMA_VERSION,
};
pub use verify::{
    EnvelopeBuilder, NullVerifier, SignatureVerifier, SignatureVerifyResult,
};
