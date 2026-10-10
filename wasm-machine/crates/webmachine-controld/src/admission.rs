//! Admission controller — decides what machines are allowed to run.

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use webmachine_types::admission::{self, HostPolicy, StartRequest, AdmissionStatus};
use webmachine_types::execution::{ExecutionRequest, CellResourceLimits, RuntimeBackend, AdmittedArtifact};

/// Controls admission of machine execution requests.
pub struct AdmissionController {
    policy: HostPolicy,
    admitted_count: u32,
}

impl AdmissionController {
    pub fn new() -> Self {
        Self {
            policy: HostPolicy::local_dev(),
            admitted_count: 0,
        }
    }

    /// Admit a start request and produce a signed execution request.
    ///
    /// `caller` is the authenticated principal id (from the Bearer-token session);
    /// pass `None` only in unauthenticated dev mode. It is included in the signed
    /// admission tuple so execd can verify who admitted the machine.
    pub fn admit(
        &mut self,
        req: &StartRequest,
        caller: Option<&str>,
        caller_session_id: Option<&str>,
        signing_key: &SigningKey,
    ) -> Result<ExecutionRequest, String> {
        let outcome = admission::admit(req, &self.policy, self.admitted_count);
        if outcome.status != AdmissionStatus::Admitted {
            return Err(format!("denied: {}", outcome.reason));
        }

        self.admitted_count += 1;

        // Collect artifact refs from the spec
        let mut artifacts = Vec::new();
        artifacts.push(AdmittedArtifact {
            digest: req.spec.kernel_ref.digest.clone(),
            size: req.spec.kernel_ref.size,
            role: "kernel".into(),
        });
        if let Some(ref rootfs) = req.spec.rootfs_ref {
            artifacts.push(AdmittedArtifact {
                digest: rootfs.digest.clone(),
                size: rootfs.size,
                role: "rootfs".into(),
            });
        }

        let machine_id = outcome.machine_id;
        let machine_spec_digest = req.spec.compute_id();
        let payload = ExecutionRequest::admission_tuple_bytes(
            &machine_id,
            &machine_spec_digest,
            caller,
            caller_session_id,
        );
        let signature = signing_key.sign(&payload);
        let signature_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(signature.to_bytes());
        let verifying_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(signing_key.verifying_key().to_bytes());

        Ok(ExecutionRequest {
            machine_id,
            machine_spec_digest,
            spec: req.spec.clone(),
            admitted_artifacts: artifacts,
            capabilities: webmachine_types::capability::CapabilityManifest::default(),
            runtime_backend: RuntimeBackend::Wasmtime,
            resource_limits: CellResourceLimits {
                memory_bytes: req.spec.capability_profile.memory_bytes,
                cpus: req.spec.capability_profile.cpus as f32,
                ..Default::default()
            },
            environment: Vec::new(),
            restore_from: req.restore_from.clone(),
            caller: caller.map(String::from),
            caller_session_id: caller_session_id.map(String::from),
            signature: signature_b64,
            signing_key: verifying_b64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Verifier, VerifyingKey};
    use webmachine_types::artifact::ArtifactRef;
    use webmachine_types::machine::{CapabilityProfile, MachineSpec};

    fn dev_spec() -> MachineSpec {
        MachineSpec {
            schema_version: "1".into(),
            name: "test".into(),
            machine_id: String::new(),
            capability_profile: CapabilityProfile {
                trust_mode: "strict".into(),
                filesystem: true,
                network: false,
                compute: false,
                repository: false,
                memory_bytes: 128 * 1024 * 1024,
                cpus: 1,
            },
            kernel_ref: ArtifactRef {
                digest: "blake3:kernel".into(),
                size: 4096,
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
        }
    }

    #[test]
    fn admit_signs_admission_tuple_with_caller() {
        let mut ctrl = AdmissionController::new();
        let key = SigningKey::generate(&mut rand_core::OsRng);
        let req = webmachine_types::admission::StartRequest {
            spec: dev_spec(),
            restore_from: None,
            target: None,
        };
        let exec = ctrl.admit(&req, Some("alice"), Some("sess-a"), &key).unwrap();
        assert_eq!(exec.caller.as_deref(), Some("alice"));
        assert_eq!(exec.caller_session_id.as_deref(), Some("sess-a"));
        assert!(!exec.signature.is_empty());
        assert!(!exec.signing_key.is_empty());

        // Verify signature reconstructs.
        use base64::Engine;
        let sig_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&exec.signature).unwrap();
        let vk_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&exec.signing_key).unwrap();
        let sig = ed25519_dalek::Signature::from_slice(&sig_bytes).unwrap();
        let vk = VerifyingKey::from_bytes(&vk_bytes.try_into().unwrap()).unwrap();
        let payload = ExecutionRequest::admission_tuple_bytes(
            &exec.machine_id, &exec.machine_spec_digest, Some("alice"), Some("sess-a"),
        );
        assert!(vk.verify(&payload, &sig).is_ok(), "controld signature must verify");
    }

    #[test]
    fn admit_with_different_caller_produces_different_signature() {
        let mut ctrl = AdmissionController::new();
        let key = SigningKey::generate(&mut rand_core::OsRng);
        let req = webmachine_types::admission::StartRequest {
            spec: dev_spec(),
            restore_from: None,
            target: None,
        };
        let a = ctrl.admit(&req, Some("alice"), None, &key).unwrap();
        let b = ctrl.admit(&req, Some("mallory"), None, &key).unwrap();
        assert_ne!(a.signature, b.signature, "signature must vary with caller — replay defense");
    }

    #[test]
    fn admit_with_different_session_id_produces_different_signature() {
        let mut ctrl = AdmissionController::new();
        let key = SigningKey::generate(&mut rand_core::OsRng);
        let req = webmachine_types::admission::StartRequest {
            spec: dev_spec(),
            restore_from: None,
            target: None,
        };
        let a = ctrl.admit(&req, Some("alice"), Some("sess-a"), &key).unwrap();
        let b = ctrl.admit(&req, Some("alice"), Some("sess-b"), &key).unwrap();
        assert_ne!(a.signature, b.signature,
            "session id must enter the signed payload — otherwise a revoked-session token could be replayed");
    }
}
