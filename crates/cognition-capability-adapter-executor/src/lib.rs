//! Minimal sequential executor for
//! [`cognition_capability_api::pipeline::PipelinePlan`].
//!
//! # Scope
//!
//! Executes pipelines whose stages are **Value-in, Value-out** —
//! `Operation::Generate` and `Operation::Transform`.  This is
//! the narrow slice with clean input/output threading semantics
//! (both take a `Value` context and return a `Value`).
//!
//! Multi-stage detection / classification / segmentation
//! (Detect → Classify with per-region cropping, Segment →
//! Estimate with mask-restricted regions, etc.) is downstream
//! work — those pipelines need per-op typed I/O routing that
//! this executor deliberately doesn't attempt.  Callers with
//! those shapes get an explicit
//! [`CapabilityError::Invariant`] rather than a silent
//! incorrect execution.
//!
//! # Example
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use cognition_capability_adapter_executor::PipelineExecutor;
//! # use cognition_capability_adapter_registry::AdapterRegistry;
//! # use cognition_capability_api::{
//! #     pipeline::PipelinePlan,
//! #     value::Value,
//! # };
//! # fn demo(plan: PipelinePlan, registry: AdapterRegistry, input: Value)
//! #     -> Result<Value, cognition_capability_api::CapabilityError>
//! # {
//! let executor = PipelineExecutor::new(&registry);
//! executor.run(&plan, input)
//! # }
//! ```

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_registry::AdapterRegistry;
use cognition_capability_api::{
    invoke::NamedValue,
    operation::Operation,
    pipeline::{PipelinePlan, StageBinding},
    request::{GenerateRequest, TransformRequest},
    value::Value,
    CapabilityError, Result,
};

/// Executes a [`PipelinePlan`] against an [`AdapterRegistry`].
///
/// Borrows the registry for the executor's lifetime — cheap and
/// obvious, since the executor holds no mutable state.
pub struct PipelineExecutor<'r> {
    registry: &'r AdapterRegistry,
}

impl<'r> PipelineExecutor<'r> {
    /// Build the executor over a registry.
    pub fn new(registry: &'r AdapterRegistry) -> Self {
        Self { registry }
    }

    /// Execute `plan` starting from `input`, returning the final
    /// stage's output.
    ///
    /// Errors:
    /// * `CapabilityError::NoMatch` — a stage's `(model_id,
    ///   model_revision)` isn't in the registry.
    /// * `CapabilityError::Invariant` — a stage uses an operation
    ///   this executor doesn't support (anything other than
    ///   Generate / Transform), or a `StageBinding` references
    ///   an out-of-range prior stage.
    /// * Adapter errors — propagated verbatim from the underlying
    ///   `Cognition::generate` / `transform` call.
    pub fn run(&self, plan: &PipelinePlan, input: Value) -> Result<Value> {
        if plan.stages.is_empty() {
            return Ok(input);
        }

        // Store each stage's Value output so downstream stages
        // can bind to it by index.  Preserves stage order.
        let mut outputs: Vec<Value> = Vec::with_capacity(plan.stages.len());

        for (stage_idx, stage) in plan.stages.iter().enumerate() {
            let stage_input = match &stage.binding {
                StageBinding::PipelineInput => input.clone(),
                StageBinding::StageOutput { stage: prev } => {
                    let prev_idx = *prev as usize;
                    if prev_idx >= stage_idx {
                        return Err(CapabilityError::Invariant(format!(
                            "stage {stage_idx} `{}` binds to stage {prev_idx}, \
                             which is at or after itself",
                            stage.label
                        )));
                    }
                    outputs[prev_idx].clone()
                }
            };

            let plan_ref = &stage.execution;
            let (_desc, adapter) = self
                .registry
                .get(&plan_ref.model_id, &plan_ref.model_revision)
                .ok_or_else(|| {
                    CapabilityError::NoMatch(format!(
                        "stage {stage_idx} `{}`: no adapter registered for \
                         model {:?} revision {:?}",
                        stage.label, plan_ref.model_id, plan_ref.model_revision,
                    ))
                })?;

            let output = match plan_ref.operation {
                Operation::Generate => {
                    let req = GenerateRequest {
                        context: vec![NamedValue {
                            name: default_context_slot(&stage_input),
                            value: stage_input,
                        }],
                        // Default the generate output modality to
                        // whatever the caller declared in
                        // options.parameters, else "text".  A
                        // more principled fix would read the
                        // stage's outputs metadata from the
                        // descriptor; for MVP we keep it simple.
                        output: plan_ref
                            .options
                            .parameters
                            .get("output-modality")
                            .and_then(|v| v.as_str())
                            .unwrap_or("text")
                            .to_string(),
                        model: Some(plan_ref.model_id.clone()),
                        options: plan_ref.options.clone(),
                    };
                    adapter.generate(req)?
                }
                Operation::Transform => {
                    let req = TransformRequest {
                        input: stage_input,
                        instruction: parse_instruction_from_options(
                            &plan_ref.options,
                        ),
                        model: Some(plan_ref.model_id.clone()),
                        options: plan_ref.options.clone(),
                    };
                    adapter.transform(req)?
                }
                other => {
                    return Err(CapabilityError::Invariant(format!(
                        "stage {stage_idx} `{}`: operation {other:?} is not \
                         supported by this minimal executor (accepts Generate \
                         and Transform only). Multi-op pipelines with typed \
                         per-op I/O routing are downstream work.",
                        stage.label
                    )));
                }
            };

            outputs.push(output);
        }

        // Return the LAST stage's output — that's the pipeline's
        // return value.
        Ok(outputs.pop().expect("non-empty plan checked above"))
    }
}

/// Pick a default context-slot name based on the input's
/// modality.  Text → `"prompt"` (standard); everything else →
/// `"input"` (fallback).
fn default_context_slot(v: &Value) -> String {
    match v {
        Value::Text(_) => "prompt".to_string(),
        _ => "input".to_string(),
    }
}

/// If `options.parameters["instruction"]` is a JSON string,
/// wrap it as a `Value::Text` for `TransformRequest::instruction`.
/// Other shapes / absent → `None`.
fn parse_instruction_from_options(
    options: &cognition_capability_api::invoke::InvocationOptions,
) -> Option<Value> {
    let s = options.parameters.get("instruction")?.as_str()?;
    Some(Value::Text(cognition_capability_api::value::Text {
        content: s.to_string(),
        language: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        descriptor::{
            ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest,
            InputDescriptor, ModelArtifact, ModelDescriptor, OutputDescriptor,
            ParameterSchema, Precision,
        },
        invoke::InvocationOptions,
        operation::{Modality, Operation},
        pipeline::{PipelineStagePlan, StageBinding},
        request::{ClassifyRequest, EmbedRequest, GenerateRequest, TransformRequest},
        result::{Classification, Detection, Embedding, EmbeddingSpace, Normalization},
        resolver::ExecutionPlan,
        value::{Buffer, Tensor, Text},
        Cognition,
    };
    use std::sync::{Arc, Mutex};

    // A test-only Cognition impl that records calls and emits
    // whatever text the caller pins.
    struct EchoTextCog {
        response: String,
        last_generate: Mutex<Option<GenerateRequest>>,
        last_transform: Mutex<Option<TransformRequest>>,
    }

    impl EchoTextCog {
        fn new(response: impl Into<String>) -> Arc<Self> {
            Arc::new(Self {
                response: response.into(),
                last_generate: Mutex::new(None),
                last_transform: Mutex::new(None),
            })
        }
    }

    impl Cognition for EchoTextCog {
        fn generate(&self, req: GenerateRequest) -> Result<Value> {
            *self.last_generate.lock().unwrap() = Some(req);
            Ok(Value::Text(Text {
                content: self.response.clone(),
                language: None,
            }))
        }

        fn transform(&self, req: TransformRequest) -> Result<Value> {
            *self.last_transform.lock().unwrap() = Some(req);
            Ok(Value::Text(Text {
                content: self.response.clone(),
                language: None,
            }))
        }
    }

    fn descriptor(id: &str, revision: &str, op: Operation) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            revision: revision.into(),
            capabilities: vec![CapabilityDescriptor {
                operation: op,
                inputs: vec![InputDescriptor {
                    name: "input".into(),
                    modality: Modality::Text,
                    formats: vec![],
                    optional: false,
                }],
                outputs: vec![OutputDescriptor {
                    name: "output".into(),
                    kind: "text".into(),
                    metadata: Default::default(),
                }],
                parameters: ParameterSchema::default(),
                semantics: Default::default(),
            }],
            artifacts: vec![ModelArtifact {
                format: ArtifactFormat::Onnx,
                precision: Precision::Fp32,
                quantization: None,
                location: ArtifactLocation::File {
                    path: "m.onnx".into(),
                },
                requirements: Default::default(),
                checksum: Digest {
                    algorithm: "sha256".into(),
                    value: "aa".into(),
                },
            }],
            metadata: Default::default(),
            requirements: Default::default(),
            provenance: Default::default(),
        }
    }

    fn stage_plan(
        label: &str,
        binding: StageBinding,
        model_id: &str,
        model_revision: &str,
        op: Operation,
    ) -> PipelineStagePlan {
        PipelineStagePlan {
            label: label.into(),
            binding,
            execution: ExecutionPlan {
                model_id: model_id.into(),
                model_revision: model_revision.into(),
                artifact_index: 0,
                operation: op,
                capability_index: 0,
                provider: String::new(),
                device: String::new(),
                options: InvocationOptions::default(),
            },
            zero_copy_downstream: false,
        }
    }

    fn text_value(s: &str) -> Value {
        Value::Text(Text {
            content: s.into(),
            language: None,
        })
    }

    #[test]
    fn empty_plan_returns_input_unchanged() {
        let registry = AdapterRegistry::new();
        let executor = PipelineExecutor::new(&registry);
        let out = executor
            .run(
                &PipelinePlan {
                    name: None,
                    stages: vec![],
                    zero_copy_boundaries: vec![],
                },
                text_value("passthrough"),
            )
            .unwrap();
        match out {
            Value::Text(t) => assert_eq!(t.content, "passthrough"),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn single_generate_stage_runs_and_returns_response() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/gen", "r", Operation::Generate),
            EchoTextCog::new("hello world"),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "gen",
                StageBinding::PipelineInput,
                "teg:model/gen",
                "r",
                Operation::Generate,
            )],
            zero_copy_boundaries: vec![],
        };
        let executor = PipelineExecutor::new(&registry);
        let out = executor.run(&plan, text_value("say hi")).unwrap();
        match out {
            Value::Text(t) => assert_eq!(t.content, "hello world"),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn two_stage_transform_generate_threads_output_between_stages() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/prep", "r", Operation::Transform),
            EchoTextCog::new("PREPROCESSED"),
        );
        registry.register(
            descriptor("teg:model/gen", "r", Operation::Generate),
            EchoTextCog::new("final"),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![
                stage_plan(
                    "prep",
                    StageBinding::PipelineInput,
                    "teg:model/prep",
                    "r",
                    Operation::Transform,
                ),
                stage_plan(
                    "gen",
                    StageBinding::StageOutput { stage: 0 },
                    "teg:model/gen",
                    "r",
                    Operation::Generate,
                ),
            ],
            zero_copy_boundaries: vec![],
        };
        let executor = PipelineExecutor::new(&registry);
        let out = executor.run(&plan, text_value("input")).unwrap();
        match out {
            Value::Text(t) => assert_eq!(t.content, "final"),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn stage_binding_output_forwards_prior_stage_value() {
        let echo1 = EchoTextCog::new("first output");
        let echo2: Arc<EchoTextCog> = EchoTextCog::new("second output");
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/a", "r", Operation::Transform),
            echo1.clone() as Arc<dyn Cognition + Send + Sync>,
        );
        registry.register(
            descriptor("teg:model/b", "r", Operation::Transform),
            echo2.clone() as Arc<dyn Cognition + Send + Sync>,
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![
                stage_plan(
                    "a",
                    StageBinding::PipelineInput,
                    "teg:model/a",
                    "r",
                    Operation::Transform,
                ),
                stage_plan(
                    "b",
                    StageBinding::StageOutput { stage: 0 },
                    "teg:model/b",
                    "r",
                    Operation::Transform,
                ),
            ],
            zero_copy_boundaries: vec![],
        };
        let _ = PipelineExecutor::new(&registry)
            .run(&plan, text_value("start"))
            .unwrap();
        // Second stage's input must be the first stage's OUTPUT
        // (i.e. "first output"), not the pipeline's input
        // ("start").
        let req_b = echo2.last_transform.lock().unwrap().clone().unwrap();
        match req_b.input {
            Value::Text(t) => assert_eq!(t.content, "first output"),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn missing_adapter_yields_no_match_error() {
        let registry = AdapterRegistry::new();
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "gen",
                StageBinding::PipelineInput,
                "teg:model/absent",
                "r",
                Operation::Generate,
            )],
            zero_copy_boundaries: vec![],
        };
        let err = PipelineExecutor::new(&registry)
            .run(&plan, text_value("x"))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }

    #[test]
    fn unsupported_operation_yields_invariant_error() {
        // Register a model whose op is Classify — not supported
        // by this minimal executor.
        struct ClassifyOnly;
        impl Cognition for ClassifyOnly {
            fn classify(&self, _req: ClassifyRequest) -> Result<Classification> {
                Ok(Classification::default())
            }
        }
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            Arc::new(ClassifyOnly),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "cls",
                StageBinding::PipelineInput,
                "teg:model/cls",
                "r",
                Operation::Classify,
            )],
            zero_copy_boundaries: vec![],
        };
        let err = PipelineExecutor::new(&registry)
            .run(&plan, text_value("x"))
            .unwrap_err();
        match err {
            CapabilityError::Invariant(msg) => {
                assert!(msg.contains("Classify") || msg.contains("not supported"))
            }
            other => panic!("expected Invariant, got {other:?}"),
        }
    }

    #[test]
    fn out_of_range_stage_binding_yields_invariant() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/g", "r", Operation::Generate),
            EchoTextCog::new("ok"),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "self-ref",
                // Illegal: stage 0 binding to stage 0.
                StageBinding::StageOutput { stage: 0 },
                "teg:model/g",
                "r",
                Operation::Generate,
            )],
            zero_copy_boundaries: vec![],
        };
        let err = PipelineExecutor::new(&registry)
            .run(&plan, text_value("x"))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn adapter_error_propagates() {
        struct FailingGen;
        impl Cognition for FailingGen {
            fn generate(&self, _req: GenerateRequest) -> Result<Value> {
                Err(CapabilityError::Runtime("boom".into()))
            }
        }
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/g", "r", Operation::Generate),
            Arc::new(FailingGen),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "g",
                StageBinding::PipelineInput,
                "teg:model/g",
                "r",
                Operation::Generate,
            )],
            zero_copy_boundaries: vec![],
        };
        let err = PipelineExecutor::new(&registry)
            .run(&plan, text_value("x"))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Runtime(_)), "got {err:?}");
    }

    #[test]
    fn default_context_slot_is_prompt_for_text() {
        let cog = EchoTextCog::new("out");
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/g", "r", Operation::Generate),
            cog.clone() as Arc<dyn Cognition + Send + Sync>,
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "g",
                StageBinding::PipelineInput,
                "teg:model/g",
                "r",
                Operation::Generate,
            )],
            zero_copy_boundaries: vec![],
        };
        PipelineExecutor::new(&registry)
            .run(&plan, text_value("hi"))
            .unwrap();
        let req = cog.last_generate.lock().unwrap().clone().unwrap();
        assert_eq!(req.context[0].name, "prompt");
    }

    #[test]
    fn embed_rejected_as_unsupported() {
        // Even though embed returns a rich Embedding type (not a
        // Value), the executor here only supports Value-in
        // Value-out ops.  Ensure embed is rejected.
        struct EmbedOnly;
        impl Cognition for EmbedOnly {
            fn embed(&self, _req: EmbedRequest) -> Result<Embedding> {
                Ok(Embedding {
                    vector: Tensor {
                        data: Buffer::from_vec(vec![]),
                        dtype: "f32".into(),
                        shape: vec![],
                    },
                    space: EmbeddingSpace {
                        model: "".into(),
                        revision: "".into(),
                        dimension: 0,
                        normalization: Normalization::None,
                    },
                })
            }
        }
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/e", "r", Operation::Embed),
            Arc::new(EmbedOnly),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "e",
                StageBinding::PipelineInput,
                "teg:model/e",
                "r",
                Operation::Embed,
            )],
            zero_copy_boundaries: vec![],
        };
        let err = PipelineExecutor::new(&registry)
            .run(&plan, text_value("x"))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn transform_instruction_parameter_becomes_instruction_value() {
        let cog = EchoTextCog::new("out");
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/t", "r", Operation::Transform),
            cog.clone() as Arc<dyn Cognition + Send + Sync>,
        );
        let mut stage = stage_plan(
            "t",
            StageBinding::PipelineInput,
            "teg:model/t",
            "r",
            Operation::Transform,
        );
        stage.execution.options = stage
            .execution
            .options
            .with_param("instruction", serde_json::Value::String("prep".into()));
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage],
            zero_copy_boundaries: vec![],
        };
        PipelineExecutor::new(&registry)
            .run(&plan, text_value("x"))
            .unwrap();
        let req = cog.last_transform.lock().unwrap().clone().unwrap();
        match req.instruction {
            Some(Value::Text(t)) => assert_eq!(t.content, "prep"),
            other => panic!("expected Text instruction, got {other:?}"),
        }
    }

    // Silence unused-imports warning for the Detection type
    // brought in via the pattern-only test above.
    #[allow(dead_code)]
    fn _unused_detection_import() -> Detection {
        Detection::default()
    }
}
