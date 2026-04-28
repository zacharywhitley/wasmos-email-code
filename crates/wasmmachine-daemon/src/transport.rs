//! Machine transport — move machines between daemons.

use std::sync::Arc;
use wasmmachine_types::transport::*;
use crate::cache::DaemonCache;

/// Handles machine transport operations.
pub struct TransportHandler {
    cache: Arc<DaemonCache>,
    daemon_id: String,
}

impl TransportHandler {
    pub fn new(cache: Arc<DaemonCache>, daemon_id: String) -> Self {
        Self { cache, daemon_id }
    }

    /// Prepare a transport manifest for a machine instance.
    pub fn prepare(&self, machine_id: &str, instance_id: &str, destination: &str, mode: TransportMode) -> MachineTransportManifest {
        // Collect all artifact refs from the cache for this machine
        // In a full implementation, this reads the machine spec and
        // builds the ref lists from its artifact graph.
        MachineTransportManifest {
            machine_id: machine_id.into(),
            instance_id: instance_id.into(),
            source_daemon: self.daemon_id.clone(),
            destination_daemon: destination.into(),
            mode,
            immutable_refs: Vec::new(),
            mutable_refs: Vec::new(),
            runtime_refs: Vec::new(),
            spec: wasmmachine_types::machine::MachineSpec {
                schema_version: "1.0".into(),
                name: machine_id.into(),
                machine_id: machine_id.into(),
                capability_profile: wasmmachine_types::machine::CapabilityProfile {
                    trust_mode: "strict".into(),
                    filesystem: true,
                    network: false,
                    compute: false,
                    repository: false,
                    memory_bytes: 64 * 1024 * 1024,
                    cpus: 1,
                },
                kernel_ref: wasmmachine_types::artifact::ArtifactRef {
                    digest: String::new(),
                    size: 0,
                    media_type: "application/x-bzimage".into(),
                    sources: Vec::new(),
                },
                rootfs_ref: None,
                disk_refs: Vec::new(),
                snapshot_refs: Vec::new(),
                tool_refs: Vec::new(),
                restore_policy: None,
                vtpm_binding: None,
                network_attachments: Vec::new(),
                network_policy: None,
                policy_ref: None,
                deployment_hints: Vec::new(),
            },
            attachment_requirements: Vec::new(),
            created_at: now_ms(),
        }
    }

    /// Handle a negotiate request from a source daemon.
    /// Returns which refs we're missing.
    pub fn negotiate(&self, manifest: &MachineTransportManifest) -> NegotiateResponse {
        let all_digests: Vec<String> = manifest.immutable_refs.iter()
            .chain(manifest.mutable_refs.iter())
            .chain(manifest.runtime_refs.iter())
            .map(|r| r.digest.clone())
            .collect();

        let missing = self.cache.missing(&all_digests);
        let present: Vec<String> = all_digests.into_iter()
            .filter(|d| !missing.contains(d))
            .collect();

        NegotiateResponse { missing, present }
    }

    /// Store a pushed blob.
    pub fn receive_blob(&self, digest: &str, data: &[u8]) -> Result<(), String> {
        self.cache.put_verified(digest, data)?;
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
