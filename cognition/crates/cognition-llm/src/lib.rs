//! Phase 0 LLM runtime traits, records, and MockEngine.
//!
//! Mirrors the WIT contracts filed in cognition's `wit/spec/`:
//! - `tegmentum:cognition-llm-engine@0.1.0` (`wit/spec/llm-engine.wit`)
//! - `tegmentum:cognition-tokenizer@0.1.0` (`wit/spec/llm-tokenizer.wit`)
//! - `tegmentum:cognition-device@0.1.0` (`wit/spec/llm-device.wit`)
//!
//! Sourced from `docs/spec/cognition-llm-runtime.md` §§10-19, 29, 36, 41, 51.
//!
//! # Scope
//!
//! This crate is the Rust-side representation of the Phase 0
//! contracts (§58 Phase 0 deliverable: "Rust bindings compile;
//! mock LLM engine passes conformance tests"). It does NOT
//! wit-bindgen the WIT — a follow-on batch wires up wit-bindgen
//! for real component embedding; the traits here are the source
//! of truth for in-process consumers until that lands, and a
//! trivial adapter will bridge the two shapes.
//!
//! # Layers
//!
//! ```text
//!   engine (LlmEngine trait)
//!     → EngineModel (weights + immutable state)
//!         → Session (KV / sampler / stats)
//!             → Generation (event stream, pull next())
//! ```
//!
//! AD-1 (§60): none of this exposes engine-specific concepts
//! (llama.cpp / GGUF / vLLM / ...). Every implementation lives
//! behind these traits.

pub mod batching;
pub mod cancel;
pub mod conformance;
pub mod continuous_batch;
pub mod cpu;
pub mod engine;
pub mod error;
pub mod facade;
pub mod fork;
pub mod golden;
pub mod kv_key;
pub mod lazy_artifact;
pub mod lora;
pub mod mock;
pub mod paged_kv;
pub mod perfdb;
pub mod planner;
pub mod policy;
pub mod prefix_cache;
pub mod recovery;
pub mod resolver;
pub mod sampler;
pub mod stop_criteria;
pub mod session_batch_step;
pub mod session_cache;
pub mod speculative;
pub mod telemetry;
pub mod tokenizer;
pub mod stage_capabilities;
pub mod tool_dispatch;
pub mod tool_permissions;
pub mod types;

pub mod model_verbs;
pub use model_verbs::{
    ChatOutcome, CompleteOutcome, EmbedOptions as ModelEmbedOptions, EmbedOutcome, ModelVerbs,
    RerankOptions as ModelRerankOptions, RerankOutcome, UsageRecord, VerbError,
};

pub mod llm_manifest;
pub use llm_manifest::{
    ChatTemplateRef, LlmModelManifest, LlmTask, TokenizerRef as LlmManifestTokenizerRef,
};

pub mod candidate_filter;
pub use candidate_filter::{filter_and_rank, filter_candidates, LlmCandidate, LlmCandidateQuery};

pub mod chunked_prefill;
pub use chunked_prefill::{
    ChunkedPrefillPolicy, ChunkedPrefillScheduler, PrefillWork, ScheduledChunk,
};

pub mod webgpu_adopt;
pub use webgpu_adopt::{
    supports_model as webgpu_supports_model, FixedWebgpuProbe, ModelKernelNeeds,
    NullWebgpuProbe, WebgpuCapabilities, WebgpuProbe, WebgpuSupport,
};

pub mod lazy_backend;
pub use lazy_backend::{read_all_to_vec, stream_ranges, LazyBackendLoad, LazyLoadFailure};

pub mod dispatch;
pub use dispatch::{DispatchRegistry, DispatchRule, DispatchTarget, DispatchVerb};

pub mod js_api;
pub use js_api::{destructure as js_destructure, error_response as js_error_response, JsError, JsRequest, JsResponse, JsVerb};

pub mod security_guards;
pub use security_guards::{
    AllowedTaskGuard, ArtifactSizeGuard, AttemptContext, CallerGrant, GuardChain, GuardDecision,
    RemoteEndpointGuard, SecurityGuard, SignatureGuard,
};

pub use batching::{BatchRequest, BatchingBackend, NoopBatcher};
pub use continuous_batch::{
    ActiveRequest, AdmissionOutcome, BatchStep, BatcherStats, CompletionReason,
    ContinuousBatcher, StepOutcome,
};
pub use cancel::CancelSignal;
pub use engine::{EngineModel, Generation, LlmEngine, Session};
pub use error::{EngineError, GenerationError, TokenizerError};
pub use cpu::{CpuCapabilities, SimdSupport};
pub use facade::{ChatBuilder, Cognition, LoadedModel, ModelBuilder, SpeculativeGeneration};
pub use fork::{fork, fork_seq, fork_via_snapshot, fork_via_snapshot_seq, fork_within};
pub use kv_key::KvKey;
pub use lazy_artifact::{
    FileArtifact, InMemoryArtifact, LazyArtifact, LazyArtifactBridge, LazyArtifactError,
};
#[cfg(feature = "mmap")]
pub use lazy_artifact::MmapArtifact;
pub use lora::{LoraAdapter, LoraHandle, LoraStackPolicy};
pub use paged_kv::{PageId, PagedKvAllocator, SessionPageTable};
pub use prefix_cache::{InMemoryPrefixCache, PrefixCache, PrefixEntry, PrefixHit};
pub use session_batch_step::SessionBatchStep;
pub use speculative::{speculative_generate, SpeculationStats, SpeculativeRun};
pub use perfdb::{
    key_from_engine, BenchHarness, InMemoryPerfDatabase, JsonFilePerfDatabase, PerfDatabase,
    PerfKey, PerfMeasurement, PerfRecord, PerfSummary, ReferenceModelClass,
    ReferenceQuantization,
};
pub use sampler::{PipelineOrder, SamplerPipeline, SamplerStage};
pub use planner::{rank_candidates, PlannerCandidate, PlannerConfig, PlannerRequest};
pub use telemetry::{
    InstrumentedGeneration, SharedUsageAggregator, TelemetrySample, UsageAggregator,
    UsageRollup,
};
pub use tool_dispatch::{
    dispatch_with_policy, AllowAllPolicy, AllowListPolicy, DenyAllPolicy, PolicyDecision,
    ToolDispatcher, ToolPolicy,
};
pub use tool_permissions::{
    dispatch_with_stage_permissions, stage_tool_grant, PermissionSetToolPolicy,
    SerializedPermission, SerializedPermissionSet, StagePermissionsMap, ToolGrant,
    ToolPermissionViolation, TOOL_PERMISSION_TAG,
};
pub use stop_criteria::{StopChecker, StopCriterion};
pub use mock::MockEngine;
pub use policy::{ExecutionPolicy, SessionResourceLimits};
pub use recovery::{DefaultRetryPolicy, FallbackChain, RetryPolicy};
pub use resolver::{FallbackResolver, MapResolver, Registry, Resolver, StaticResolver};
pub use tokenizer::{DecodeOptions, EncodeOptions, Tokenizer};
pub use types::{
    Content, DeviceKind, EmbedOptions, Embedding, EngineFeature, EngineInfo,
    ExecutionRequirements, FinishReason, GenerationEvent, GenerationOptions, Grammar,
    LoadOptions, MediaRef, MemoryClass, MemoryInfo, Message, ModelRef, PoolingKind,
    ResponseFormat, Role,
    SessionOptions, SessionStats, SpeculativeConfig, SupportDetail, SupportReason, SupportResult,
    Task, TextEvent, TokenEvent, TokenizerRef, Tool, ToolCallAccumulator, ToolCallDeltaEvent,
    ToolCallEvent, ToolResult, UsageEvent,
};
