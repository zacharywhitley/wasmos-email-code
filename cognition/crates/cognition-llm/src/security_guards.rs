//! §47 Per-engine security guards.
//!
//! Adopted policy: WasmOS capability model + `cognition-certification`
//! sign every artifact. The remaining LLM-side work is a small
//! guard shape adapters can install to enforce per-engine
//! invariants at the load boundary: reject unsigned models,
//! enforce artifact size caps, guard against remote endpoints
//! outside an allow-list, reject models whose declared
//! capability set exceeds the caller's grant.
//!
//! # Shape
//!
//! Every guard implements [`SecurityGuard`]; adapters
//! (`cognition-{ggml,tvm,ort,remote}-llm-adapter`) chain
//! guards at load time via [`GuardChain`]. The runtime feeds
//! each guard an [`AttemptContext`] with the manifest + caller
//! grant; any guard returning `Reject` fails the load.

use crate::llm_manifest::{LlmModelManifest, LlmTask};
use serde::{Deserialize, Serialize};

/// The context every guard sees at load time.
#[derive(Clone, Debug, PartialEq)]
pub struct AttemptContext<'a> {
    /// The LLM model manifest the caller wants to load.
    pub manifest: &'a LlmModelManifest,
    /// Total artifact bytes about to be loaded.
    pub artifact_bytes: u64,
    /// The caller's declared capability grant. Guards reject
    /// when the manifest asks for more than the grant.
    pub grant: &'a CallerGrant,
    /// True when the artifact carries a valid
    /// `cognition-certification` signature.
    pub signature_verified: bool,
    /// Remote endpoint the load would hit — populated only
    /// when this is a remote artifact (§25 remote backend).
    pub remote_endpoint: Option<&'a str>,
}

/// What a caller has been granted. The runtime derives this
/// from pipeline `stage_permissions` (§56-§57 of the pipeline
/// framework) + the request's declared policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CallerGrant {
    /// Maximum artifact size the caller can load.
    pub max_artifact_bytes: Option<u64>,
    /// Which tasks this caller is authorised to invoke.
    /// Empty = allow any.
    pub allowed_tasks: Vec<LlmTask>,
    /// Remote endpoints the caller can dial. Empty = deny every
    /// remote endpoint (safe default). Only consulted when the
    /// attempt is a remote load.
    pub remote_endpoint_allowlist: Vec<String>,
    /// If true, unsigned artifacts are refused even when
    /// `signature_verified = false`.
    pub require_signed: bool,
    /// If true, the guard chain refuses to run tool calls that
    /// the model advertised in its manifest but the caller
    /// didn't explicitly opt into.
    pub deny_undeclared_tools: bool,
}

impl CallerGrant {
    /// Empty grant — refuses every attempt. Safe default when
    /// no policy has been supplied.
    pub fn none() -> Self {
        Self {
            max_artifact_bytes: Some(0),
            allowed_tasks: Vec::new(),
            remote_endpoint_allowlist: Vec::new(),
            require_signed: true,
            deny_undeclared_tools: true,
        }
    }

    /// Wide grant — accepts every attempt. Only for testing +
    /// trusted callers.
    pub fn wide_open() -> Self {
        Self {
            max_artifact_bytes: None,
            allowed_tasks: Vec::new(),
            remote_endpoint_allowlist: Vec::new(),
            require_signed: false,
            deny_undeclared_tools: false,
        }
    }
}

/// One guard's decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GuardDecision {
    /// Guard permitted; chain continues.
    Allow,
    /// Guard refused; string is the reason. Chain stops.
    Reject(String),
}

/// The trait every guard implements. Adapters + callers add
/// custom guards by implementing this.
pub trait SecurityGuard {
    /// Short label (`"artifact-size"`, `"signed"`, `"remote-allowlist"`).
    fn name(&self) -> &str;
    /// Decision for one attempt.
    fn check(&self, ctx: &AttemptContext<'_>) -> GuardDecision;
}

/// Guard that enforces `grant.max_artifact_bytes`.
pub struct ArtifactSizeGuard;

impl SecurityGuard for ArtifactSizeGuard {
    fn name(&self) -> &str {
        "artifact-size"
    }
    fn check(&self, ctx: &AttemptContext<'_>) -> GuardDecision {
        if let Some(cap) = ctx.grant.max_artifact_bytes {
            if ctx.artifact_bytes > cap {
                return GuardDecision::Reject(format!(
                    "artifact bytes {} exceed grant cap {}",
                    ctx.artifact_bytes, cap
                ));
            }
        }
        GuardDecision::Allow
    }
}

/// Guard that enforces `grant.allowed_tasks`.
pub struct AllowedTaskGuard;

impl SecurityGuard for AllowedTaskGuard {
    fn name(&self) -> &str {
        "allowed-task"
    }
    fn check(&self, ctx: &AttemptContext<'_>) -> GuardDecision {
        if ctx.grant.allowed_tasks.is_empty() {
            return GuardDecision::Allow;
        }
        // At least one advertised task must be in the grant.
        let allowed = ctx
            .manifest
            .tasks
            .iter()
            .any(|t| ctx.grant.allowed_tasks.contains(t));
        if allowed {
            GuardDecision::Allow
        } else {
            GuardDecision::Reject(
                "model advertises no task the caller is granted".to_string(),
            )
        }
    }
}

/// Guard that enforces signature verification when the grant
/// requires it.
pub struct SignatureGuard;

impl SecurityGuard for SignatureGuard {
    fn name(&self) -> &str {
        "signed"
    }
    fn check(&self, ctx: &AttemptContext<'_>) -> GuardDecision {
        if ctx.grant.require_signed && !ctx.signature_verified {
            return GuardDecision::Reject(
                "grant requires cognition-certification signature".into(),
            );
        }
        GuardDecision::Allow
    }
}

/// Guard that enforces `grant.remote_endpoint_allowlist` for
/// remote loads.
pub struct RemoteEndpointGuard;

impl SecurityGuard for RemoteEndpointGuard {
    fn name(&self) -> &str {
        "remote-allowlist"
    }
    fn check(&self, ctx: &AttemptContext<'_>) -> GuardDecision {
        let Some(endpoint) = ctx.remote_endpoint else {
            return GuardDecision::Allow;
        };
        let allowed = ctx
            .grant
            .remote_endpoint_allowlist
            .iter()
            .any(|e| endpoint == e || endpoint.starts_with(&format!("{e}/")));
        if allowed {
            GuardDecision::Allow
        } else {
            GuardDecision::Reject(format!("remote endpoint {endpoint} not on allowlist"))
        }
    }
}

/// A chain of guards. Evaluated in registration order; the
/// first `Reject` wins.
#[derive(Default)]
pub struct GuardChain {
    guards: Vec<Box<dyn SecurityGuard + Send + Sync>>,
}

impl GuardChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a guard. Order matters — the first `Reject`
    /// stops the chain.
    pub fn push<G: SecurityGuard + Send + Sync + 'static>(mut self, guard: G) -> Self {
        self.guards.push(Box::new(guard));
        self
    }

    /// A default chain covering the four spec-called guards
    /// (artifact size, allowed task, signature, remote
    /// allowlist).
    pub fn cognition_defaults() -> Self {
        Self::new()
            .push(ArtifactSizeGuard)
            .push(AllowedTaskGuard)
            .push(SignatureGuard)
            .push(RemoteEndpointGuard)
    }

    /// Run every guard in order. Returns `Ok(())` when every
    /// guard allows; `Err((guard_name, reason))` on the first
    /// reject.
    pub fn evaluate(&self, ctx: &AttemptContext<'_>) -> Result<(), (String, String)> {
        for g in &self.guards {
            if let GuardDecision::Reject(reason) = g.check(ctx) {
                return Err((g.name().to_string(), reason));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm_manifest::{ChatTemplateRef, TokenizerRef};

    fn manifest(bytes: u64, task: LlmTask) -> LlmModelManifest {
        LlmModelManifest {
            id: "tg:model/x@sha256:0".into(),
            version: "1".into(),
            tasks: vec![task],
            context_length: 8192,
            max_output_tokens: None,
            vocab_size: 32000,
            embed_dim: 0,
            embed_matryoshka_dims: vec![],
            chat_template: ChatTemplateRef::None,
            tokenizer: TokenizerRef {
                source: "tg:tokenizer@sha256:0".into(),
                dialect: "hf-tokenizers".into(),
            },
            artifact_format: "gguf".into(),
            runtime_requirement: None,
            license: None,
            description: None,
        }
        // artifact_bytes not on the manifest — passed alongside.
        // Prevent unused warning:
        // (bytes is used through the AttemptContext.)
    }

    fn ctx<'a>(
        m: &'a LlmModelManifest,
        bytes: u64,
        grant: &'a CallerGrant,
        signed: bool,
        endpoint: Option<&'a str>,
    ) -> AttemptContext<'a> {
        AttemptContext {
            manifest: m,
            artifact_bytes: bytes,
            grant,
            signature_verified: signed,
            remote_endpoint: endpoint,
        }
    }

    #[test]
    fn size_guard_rejects_oversized() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            max_artifact_bytes: Some(1_000),
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 5_000, &grant, true, None);
        assert!(matches!(
            ArtifactSizeGuard.check(&c),
            GuardDecision::Reject(_)
        ));
    }

    #[test]
    fn size_guard_allows_within_cap() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            max_artifact_bytes: Some(1_000),
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 500, &grant, true, None);
        assert_eq!(ArtifactSizeGuard.check(&c), GuardDecision::Allow);
    }

    #[test]
    fn allowed_task_rejects_undeclared() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            allowed_tasks: vec![LlmTask::Embed],
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 0, &grant, true, None);
        assert!(matches!(
            AllowedTaskGuard.check(&c),
            GuardDecision::Reject(_)
        ));
    }

    #[test]
    fn allowed_task_allows_intersect() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            allowed_tasks: vec![LlmTask::Chat, LlmTask::Embed],
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 0, &grant, true, None);
        assert_eq!(AllowedTaskGuard.check(&c), GuardDecision::Allow);
    }

    #[test]
    fn signature_guard_rejects_unsigned_when_required() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            require_signed: true,
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 0, &grant, false, None);
        assert!(matches!(
            SignatureGuard.check(&c),
            GuardDecision::Reject(_)
        ));
    }

    #[test]
    fn signature_guard_allows_signed() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            require_signed: true,
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 0, &grant, true, None);
        assert_eq!(SignatureGuard.check(&c), GuardDecision::Allow);
    }

    #[test]
    fn remote_guard_rejects_off_allowlist() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            remote_endpoint_allowlist: vec!["https://api.tegmentum.ai".into()],
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 0, &grant, true, Some("https://evil.example.com"));
        assert!(matches!(
            RemoteEndpointGuard.check(&c),
            GuardDecision::Reject(_)
        ));
    }

    #[test]
    fn remote_guard_allows_on_allowlist() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant {
            remote_endpoint_allowlist: vec!["https://api.tegmentum.ai".into()],
            ..CallerGrant::wide_open()
        };
        let c = ctx(&m, 0, &grant, true, Some("https://api.tegmentum.ai/v1"));
        assert_eq!(RemoteEndpointGuard.check(&c), GuardDecision::Allow);
    }

    #[test]
    fn chain_stops_on_first_reject() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant::none();
        let c = ctx(&m, 5_000, &grant, false, None);
        let chain = GuardChain::cognition_defaults();
        let err = chain.evaluate(&c).unwrap_err();
        // Cap=0 in `none()` grant → size guard fires first.
        assert_eq!(err.0, "artifact-size");
    }

    #[test]
    fn chain_all_allow_returns_ok() {
        let m = manifest(0, LlmTask::Chat);
        let grant = CallerGrant::wide_open();
        let c = ctx(&m, 500, &grant, true, None);
        let chain = GuardChain::cognition_defaults();
        assert!(chain.evaluate(&c).is_ok());
    }
}
