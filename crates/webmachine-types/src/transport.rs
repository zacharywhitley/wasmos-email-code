//! Machine transport protocol types.

use crate::artifact::ArtifactRef;
use crate::machine::MachineSpec;

/// Manifest describing everything needed to transport a machine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineTransportManifest {
    /// Machine identity digest.
    pub machine_id: String,
    /// Instance being transported.
    pub instance_id: String,
    /// Source daemon ID.
    pub source_daemon: String,
    /// Destination daemon ID.
    pub destination_daemon: String,
    /// Transport mode.
    pub mode: TransportMode,
    /// Immutable content-addressed refs (kernel, rootfs, tools).
    pub immutable_refs: Vec<TransportRef>,
    /// Mutable state refs (snapshot chunks, disk overlays).
    pub mutable_refs: Vec<TransportRef>,
    /// Runtime state refs (CPU/device state for live transport).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_refs: Vec<TransportRef>,
    /// The machine spec.
    pub spec: MachineSpec,
    /// Network attachment requirements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachment_requirements: Vec<String>,
    /// Created timestamp.
    pub created_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransportMode {
    /// Quiesce → snapshot → transfer → restore → stop source.
    StopAndCopy,
    /// Snapshot → transfer → restore. Source continues running.
    Clone,
    /// Transfer immutable + optional snapshot. Do not restore.
    StageOnly,
}

/// A reference to a transferable blob.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TransportRef {
    /// Content digest.
    pub digest: String,
    /// Size in bytes.
    pub size: u64,
    /// Role of this artifact (kernel, rootfs, snapshot, cpu-state, etc.).
    pub role: String,
    /// Media type.
    pub media_type: String,
}

impl TransportRef {
    pub fn from_artifact(artifact: &ArtifactRef, role: &str) -> Self {
        Self {
            digest: artifact.digest.clone(),
            size: artifact.size,
            role: role.into(),
            media_type: artifact.media_type.clone(),
        }
    }
}

/// Response to cache negotiation — which refs the target already has.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NegotiateResponse {
    /// Digests the target is missing and needs transferred.
    pub missing: Vec<String>,
    /// Digests the target already has.
    pub present: Vec<String>,
}

/// Result of a transport operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TransportResult {
    pub success: bool,
    pub source_instance: String,
    pub destination_instance: Option<String>,
    pub blobs_transferred: u32,
    pub bytes_transferred: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}
