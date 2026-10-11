//! Phase 5b cross-stage streaming executor.
//!
//! Runs a `PipelinePlan` and returns a
//! [`Box<dyn Stream + Send>`] that yields per-stage progress
//! events followed by a terminal Final snapshot.
//!
//! # Event sequence
//!
//! For an N-stage plan:
//!
//! ```text
//! Partial({ "stage": 0, "label": "detect", "output": {...} })
//! Partial({ "stage": 1, "label": "classify", "output": {...} })
//! ...
//! Partial({ "stage": N-1, "label": "...", "output": {...} })
//! Final({ payload: [{ name: "output", value: <last stage's typed output> }] })
//! ```
//!
//! Partials go through JSON so a browser / debug UI can render
//! progress without an in-tree schema.  The Final carries the
//! last stage's output as a
//! [`cognition_capability_api::invoke::NamedOutputs`] payload
//! for adapter consumers.
//!
//! # Streaming shape today
//!
//! Adapters at the Cognition trait level are one-shot — each
//! stage's dispatch runs to completion before its event fires.
//! When the Cognition trait grows streaming variants (Phase 5c),
//! this executor can passthrough stage streams without changing
//! the outer event schema.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_executor_typed::{StageOutput, TypedPipelineExecutor};
use cognition_capability_adapter_registry::AdapterRegistry;
use cognition_capability_api::{
    invoke::{NamedOutputs, NamedValue},
    pipeline::PipelinePlan,
    stream::{OutputEvent, Stream},
    value::Value,
    CapabilityError, Result,
};

/// The streaming executor.  Wraps a `TypedPipelineExecutor`
/// and, on `run`, returns a boxed [`Stream`].
pub struct StreamingPipelineExecutor<'r> {
    registry: &'r AdapterRegistry,
}

impl<'r> StreamingPipelineExecutor<'r> {
    /// Build the executor over a registry.
    pub fn new(registry: &'r AdapterRegistry) -> Self {
        Self { registry }
    }

    /// Kick off execution.  Returns a boxed `Stream` yielding
    /// one Partial per completed stage + one Final terminal
    /// event.  On failure at any stage, the stream yields a
    /// single `Err(_)` and then closes.
    pub fn run(
        &self,
        plan: &PipelinePlan,
        input: Value,
    ) -> Box<dyn Stream + Send> {
        let typed = TypedPipelineExecutor::new(self.registry);
        let events = match execute_with_events(&typed, plan, input, self.registry) {
            Ok(events) => events,
            Err(e) => vec![StreamItem::Err(e)],
        };
        Box::new(BufferedStream {
            events: events.into_iter(),
        })
    }
}

/// Internal helper — build the Vec of events by walking the
/// plan stage-by-stage.  Uses `TypedPipelineExecutor` internally
/// but overrides `run` so we can emit per-stage events instead
/// of returning only the final output.
///
/// Phase 5c enhancement (2026-09-26): for stages whose operation
/// is `Generate`, tries `Cognition::generate_stream` first.
/// When the adapter implements it, per-token Partials flow
/// through as
/// `Partial({stage, label, delta: <inner-event-json>})`.  Fall
/// back to the buffered `TypedPipelineExecutor::run` path when
/// generate_stream returns NoMatch — every non-Generate stage
/// keeps the buffered per-stage emission unchanged.
fn execute_with_events(
    typed: &TypedPipelineExecutor<'_>,
    plan: &PipelinePlan,
    input: Value,
    registry: &cognition_capability_adapter_registry::AdapterRegistry,
) -> Result<Vec<StreamItem>> {
    if plan.stages.is_empty() {
        return Ok(vec![]);
    }

    let mut events = Vec::with_capacity(plan.stages.len() + 1);
    for i in 0..plan.stages.len() {
        let last_label = plan.stages[i].label.clone();
        let is_last = i + 1 == plan.stages.len();

        // Phase 5c fast path: Generate stage with a streaming
        // adapter.  Skip the buffered typed executor and pipe
        // the adapter's inner stream through.
        if plan.stages[i].execution.operation == cognition_capability_api::operation::Operation::Generate
        {
            if let Some(inner_events) =
                try_generate_stream(&plan.stages[i], input.clone(), plan, i, registry)?
            {
                let mut terminal_final: Option<OutputEvent> = None;
                for inner_event in inner_events {
                    match inner_event? {
                        OutputEvent::Partial(delta) => {
                            events.push(StreamItem::Ok(OutputEvent::Partial(
                                serde_json::json!({
                                    "stage": i as u32,
                                    "label": last_label,
                                    "delta": delta,
                                }),
                            )));
                        }
                        OutputEvent::Named(named) => {
                            events.push(StreamItem::Ok(OutputEvent::Partial(
                                serde_json::json!({
                                    "stage": i as u32,
                                    "label": last_label,
                                    "named": serde_json::to_value(&named)
                                        .unwrap_or(serde_json::Value::Null),
                                }),
                            )));
                        }
                        OutputEvent::Final(named) => {
                            terminal_final = Some(OutputEvent::Final(named));
                        }
                    }
                }
                if is_last {
                    if let Some(fin) = terminal_final {
                        events.push(StreamItem::Ok(fin));
                    }
                }
                continue;
            }
        }

        // Default path: run the prefix through the typed
        // executor and emit one buffered Partial for this
        // stage's completed output.
        let prefix = PipelinePlan {
            name: plan.name.clone(),
            stages: plan.stages[..=i].to_vec(),
            zero_copy_boundaries: plan.zero_copy_boundaries.clone(),
        };
        let stage_output = typed.run(&prefix, input.clone())?;
        let payload = stage_output_to_json(&stage_output);
        let partial = serde_json::json!({
            "stage": i as u32,
            "label": last_label,
            "output": payload,
        });
        events.push(StreamItem::Ok(OutputEvent::Partial(partial)));

        if is_last {
            let final_snapshot = NamedOutputs::from(vec![NamedValue {
                name: "output".into(),
                value: stage_output_to_value(&stage_output),
            }]);
            events.push(StreamItem::Ok(OutputEvent::Final(final_snapshot)));
        }
    }
    Ok(events)
}

/// Try to dispatch a Generate stage via `generate_stream`.
/// Returns `Ok(Some(events))` when the adapter implements it
/// (drains the whole stream up front — Phase 5c-lazy is a
/// future revision), `Ok(None)` when it falls through to
/// NoMatch, or `Err` on any other adapter failure.
///
/// The stage must be bound to `PipelineInput` — richer bindings
/// (StageOutput from a prior stage) fall back to the buffered
/// path so the typed executor's I/O routing handles them.
fn try_generate_stream(
    stage: &cognition_capability_api::pipeline::PipelineStagePlan,
    input: Value,
    plan: &PipelinePlan,
    stage_idx: usize,
    registry: &cognition_capability_adapter_registry::AdapterRegistry,
) -> Result<Option<Vec<Result<OutputEvent>>>> {
    use cognition_capability_api::pipeline::StageBinding;
    if !matches!(stage.binding, StageBinding::PipelineInput) {
        // Only the initial stage (or one binding to the caller
        // input) can stream; downstream binding needs prior
        // outputs which must materialize through the typed
        // executor.  Suppresses unused warning:
        let _ = (plan, stage_idx);
        return Ok(None);
    }
    let plan_ref = &stage.execution;
    let Some((_desc, adapter)) = registry.get(&plan_ref.model_id, &plan_ref.model_revision)
    else {
        // Missing adapter — surface the same NoMatch the
        // buffered path would surface later.
        return Err(CapabilityError::NoMatch(format!(
            "stage {stage_idx} `{}`: no adapter registered for model {:?} revision {:?}",
            stage.label, plan_ref.model_id, plan_ref.model_revision,
        )));
    };
    let req = cognition_capability_api::request::GenerateRequest {
        context: vec![cognition_capability_api::invoke::NamedValue {
            name: default_context_slot(&input),
            value: input,
        }],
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
    match adapter.generate_stream(req) {
        Ok(mut stream) => {
            let mut collected: Vec<Result<OutputEvent>> = Vec::new();
            while let Some(item) = stream.next() {
                collected.push(item);
            }
            Ok(Some(collected))
        }
        Err(CapabilityError::NoMatch(_)) => Ok(None),
        Err(other) => Err(other),
    }
}

fn default_context_slot(v: &Value) -> String {
    match v {
        Value::Text(_) => "prompt".to_string(),
        _ => "input".to_string(),
    }
}

fn stage_output_to_json(out: &StageOutput) -> serde_json::Value {
    match out {
        StageOutput::Value(v) => {
            serde_json::to_value(v).unwrap_or(serde_json::Value::Null)
        }
        StageOutput::Detection(d) => {
            serde_json::to_value(d).unwrap_or(serde_json::Value::Null)
        }
        StageOutput::Classification(c) => {
            serde_json::to_value(c).unwrap_or(serde_json::Value::Null)
        }
        StageOutput::Embedding(e) => {
            serde_json::to_value(e).unwrap_or(serde_json::Value::Null)
        }
        StageOutput::ObjectClassifications(pairs) => serde_json::Value::Array(
            pairs
                .iter()
                .map(|(obj, cls)| {
                    serde_json::json!({
                        "object": serde_json::to_value(obj).unwrap_or(serde_json::Value::Null),
                        "classification": serde_json::to_value(cls)
                            .unwrap_or(serde_json::Value::Null),
                    })
                })
                .collect(),
        ),
    }
}

/// Coerce a StageOutput to a Value for the terminal Final event's
/// NamedOutputs.  Non-Value shapes serialize to a
/// `Value::Structured` JSON payload so callers can still fish
/// the fields out of a uniform surface.
fn stage_output_to_value(out: &StageOutput) -> Value {
    match out {
        StageOutput::Value(v) => v.clone(),
        other => Value::Structured(cognition_capability_api::value::StructuredValue {
            data: cognition_capability_api::value::Buffer::from_vec(
                serde_json::to_vec(&stage_output_to_json(other)).unwrap_or_default(),
            ),
            format: "json".into(),
            schema: None,
        }),
    }
}

enum StreamItem {
    Ok(OutputEvent),
    Err(CapabilityError),
}

/// Buffered stream — drains a Vec of events.  Callers observe
/// the same next()->Option<Result<_>> contract as any Stream.
pub struct BufferedStream {
    events: std::vec::IntoIter<StreamItem>,
}

impl Stream for BufferedStream {
    fn next(&mut self) -> Option<Result<OutputEvent>> {
        self.events.next().map(|item| match item {
            StreamItem::Ok(e) => Ok(e),
            StreamItem::Err(e) => Err(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        descriptor::{
            ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
            ModelArtifact, ModelDescriptor, OutputDescriptor, ParameterSchema, Precision,
        },
        invoke::InvocationOptions,
        operation::{Modality, Operation},
        pipeline::{PipelineStagePlan, StageBinding},
        request::{ClassifyRequest, DetectRequest, GenerateRequest, TransformRequest},
        result::{Box2D, ClassPrediction, Classification, DetectedObject, Detection, Region},
        resolver::ExecutionPlan,
        value::{Buffer, ColorSpace, Image, PixelFormat, Text},
        Cognition,
    };
    use std::sync::Arc;

    fn descriptor(id: &str, revision: &str, op: Operation) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            revision: revision.into(),
            capabilities: vec![CapabilityDescriptor {
                operation: op,
                inputs: vec![InputDescriptor {
                    name: "input".into(),
                    modality: Modality::Image,
                    formats: vec![],
                    optional: false,
                }],
                outputs: vec![OutputDescriptor {
                    name: "output".into(),
                    kind: "value".into(),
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

    fn image_rgb8(w: u32, h: u32) -> Value {
        Value::Image(Image {
            data: Buffer::from_vec(vec![0u8; (w * h * 3) as usize]),
            format: PixelFormat::Rgb8,
            width: w,
            height: h,
            channels: 3,
            color_space: ColorSpace::SRgb,
        })
    }

    struct FixedText(String);
    impl Cognition for FixedText {
        fn transform(&self, _req: TransformRequest) -> Result<Value> {
            Ok(Value::Text(Text {
                content: self.0.clone(),
                language: None,
            }))
        }

        fn generate(&self, _req: GenerateRequest) -> Result<Value> {
            Ok(Value::Text(Text {
                content: self.0.clone(),
                language: None,
            }))
        }
    }

    struct FixedDetect {
        objects: Vec<DetectedObject>,
    }
    impl Cognition for FixedDetect {
        fn detect(&self, _req: DetectRequest) -> Result<Detection> {
            Ok(Detection {
                objects: self.objects.clone(),
            })
        }
    }

    struct FixedClassify {
        label: String,
    }
    impl Cognition for FixedClassify {
        fn classify(&self, _req: ClassifyRequest) -> Result<Classification> {
            Ok(Classification {
                predictions: vec![ClassPrediction {
                    label: self.label.clone(),
                    score: 0.9,
                }],
            })
        }
    }

    #[test]
    fn empty_plan_yields_no_events() {
        let registry = AdapterRegistry::new();
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &PipelinePlan {
                name: None,
                stages: vec![],
                zero_copy_boundaries: vec![],
            },
            image_rgb8(4, 4),
        );
        assert!(stream.next().is_none());
    }

    #[test]
    fn single_transform_stage_yields_partial_then_final() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/t", "r", Operation::Transform),
            Arc::new(FixedText("hello".into())),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "t",
                StageBinding::PipelineInput,
                "teg:model/t",
                "r",
                Operation::Transform,
            )],
            zero_copy_boundaries: vec![],
        };
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "x".into(),
                language: None,
            }),
        );
        let e1 = stream.next().unwrap().unwrap();
        match e1 {
            OutputEvent::Partial(j) => {
                assert_eq!(j["stage"], serde_json::Value::from(0));
                assert_eq!(j["label"], serde_json::Value::String("t".into()));
            }
            other => panic!("expected Partial, got {other:?}"),
        }
        let e2 = stream.next().unwrap().unwrap();
        match e2 {
            OutputEvent::Final(_) => {}
            other => panic!("expected Final, got {other:?}"),
        }
        assert!(stream.next().is_none());
    }

    #[test]
    fn two_stage_transform_chain_yields_two_partials_and_a_final() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/t1", "r", Operation::Transform),
            Arc::new(FixedText("mid".into())),
        );
        registry.register(
            descriptor("teg:model/t2", "r", Operation::Transform),
            Arc::new(FixedText("final".into())),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![
                stage_plan(
                    "t1",
                    StageBinding::PipelineInput,
                    "teg:model/t1",
                    "r",
                    Operation::Transform,
                ),
                stage_plan(
                    "t2",
                    StageBinding::StageOutput { stage: 0 },
                    "teg:model/t2",
                    "r",
                    Operation::Transform,
                ),
            ],
            zero_copy_boundaries: vec![],
        };
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "".into(),
                language: None,
            }),
        );
        let mut partials = 0;
        let mut finals = 0;
        while let Some(item) = stream.next() {
            match item.unwrap() {
                OutputEvent::Partial(_) => partials += 1,
                OutputEvent::Final(_) => finals += 1,
                _ => {}
            }
        }
        assert_eq!(partials, 2);
        assert_eq!(finals, 1);
    }

    #[test]
    fn detect_then_classify_partials_include_serialized_object_classifications() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect {
                objects: vec![DetectedObject {
                    label: "cat".into(),
                    score: 0.9,
                    region: Region::Box2D(Box2D {
                        x: 0.0,
                        y: 0.0,
                        width: 10.0,
                        height: 10.0,
                    }),
                    id: None,
                    is_thing: None,
                }],
            }),
        );
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            Arc::new(FixedClassify {
                label: "domestic".into(),
            }),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![
                stage_plan(
                    "det",
                    StageBinding::PipelineInput,
                    "teg:model/det",
                    "r",
                    Operation::Detect,
                ),
                stage_plan(
                    "cls",
                    StageBinding::StageOutput { stage: 0 },
                    "teg:model/cls",
                    "r",
                    Operation::Classify,
                ),
            ],
            zero_copy_boundaries: vec![],
        };
        let mut stream = StreamingPipelineExecutor::new(&registry).run(&plan, image_rgb8(32, 32));
        // Partial 0: Detection.
        let e0 = match stream.next().unwrap().unwrap() {
            OutputEvent::Partial(j) => j,
            other => panic!("got {other:?}"),
        };
        assert_eq!(e0["stage"], serde_json::Value::from(0));
        assert!(e0["output"]["objects"].is_array());
        // Partial 1: ObjectClassifications.
        let e1 = match stream.next().unwrap().unwrap() {
            OutputEvent::Partial(j) => j,
            other => panic!("got {other:?}"),
        };
        assert_eq!(e1["stage"], serde_json::Value::from(1));
        let arr = e1["output"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["object"]["label"], serde_json::Value::from("cat"));
        assert_eq!(
            arr[0]["classification"]["predictions"][0]["label"],
            serde_json::Value::from("domestic")
        );
        // Final.
        match stream.next().unwrap().unwrap() {
            OutputEvent::Final(named) => {
                // Terminal payload wraps the last stage's typed
                // output as a Value::Structured.
                let entries = named.as_slice();
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].name, "output");
                match &entries[0].value {
                    Value::Structured(s) => assert_eq!(s.format, "json"),
                    other => panic!("expected Structured, got {other:?}"),
                }
            }
            other => panic!("got {other:?}"),
        }
        assert!(stream.next().is_none());
    }

    #[test]
    fn adapter_error_at_any_stage_yields_single_err_and_closes() {
        struct Fail;
        impl Cognition for Fail {
            fn transform(&self, _req: TransformRequest) -> Result<Value> {
                Err(CapabilityError::Runtime("crash".into()))
            }
        }
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/t", "r", Operation::Transform),
            Arc::new(Fail),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "t",
                StageBinding::PipelineInput,
                "teg:model/t",
                "r",
                Operation::Transform,
            )],
            zero_copy_boundaries: vec![],
        };
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "x".into(),
                language: None,
            }),
        );
        match stream.next().unwrap() {
            Err(CapabilityError::Runtime(_)) => {}
            other => panic!("got {other:?}"),
        }
        assert!(stream.next().is_none());
    }

    #[test]
    fn final_snapshot_carries_last_stage_value_for_value_pipelines() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/t", "r", Operation::Transform),
            Arc::new(FixedText("last".into())),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "t",
                StageBinding::PipelineInput,
                "teg:model/t",
                "r",
                Operation::Transform,
            )],
            zero_copy_boundaries: vec![],
        };
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "".into(),
                language: None,
            }),
        );
        let _ = stream.next().unwrap().unwrap(); // Partial
        match stream.next().unwrap().unwrap() {
            OutputEvent::Final(named) => {
                let entries = named.as_slice();
                match &entries[0].value {
                    Value::Text(t) => assert_eq!(t.content, "last"),
                    other => panic!("got {other:?}"),
                }
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn partials_are_stage_ordered() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/a", "r", Operation::Transform),
            Arc::new(FixedText("A".into())),
        );
        registry.register(
            descriptor("teg:model/b", "r", Operation::Transform),
            Arc::new(FixedText("B".into())),
        );
        registry.register(
            descriptor("teg:model/c", "r", Operation::Transform),
            Arc::new(FixedText("C".into())),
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
                stage_plan(
                    "c",
                    StageBinding::StageOutput { stage: 1 },
                    "teg:model/c",
                    "r",
                    Operation::Transform,
                ),
            ],
            zero_copy_boundaries: vec![],
        };
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "".into(),
                language: None,
            }),
        );
        let mut seen_stages = Vec::new();
        while let Some(item) = stream.next() {
            if let Ok(OutputEvent::Partial(j)) = item {
                seen_stages.push(j["stage"].as_u64().unwrap() as u32);
            }
        }
        assert_eq!(seen_stages, vec![0, 1, 2]);
    }

    #[test]
    fn generate_stage_with_stream_support_emits_delta_partials() {
        // Adapter that implements generate_stream — emit a
        // handful of Partial deltas + a Final.
        struct StreamingGen;
        impl Cognition for StreamingGen {
            fn generate(&self, _req: GenerateRequest) -> Result<Value> {
                // The intra-stage path bypasses generate() —
                // but the executor also falls back to
                // typed.run() which calls generate().  Return a
                // plausible value so both paths compile.
                Ok(Value::Text(Text {
                    content: "buffered".into(),
                    language: None,
                }))
            }
            fn generate_stream(
                &self,
                _req: GenerateRequest,
            ) -> Result<Box<dyn cognition_capability_api::stream::Stream + Send>> {
                use cognition_capability_api::stream::OutputEvent;
                let events = vec![
                    OutputEvent::Partial(serde_json::json!({ "token": "one" })),
                    OutputEvent::Partial(serde_json::json!({ "token": "two" })),
                    OutputEvent::Partial(serde_json::json!({ "token": "three" })),
                    OutputEvent::Final(cognition_capability_api::invoke::NamedOutputs::from(
                        vec![cognition_capability_api::invoke::NamedValue {
                            name: "output".into(),
                            value: Value::Text(Text {
                                content: "one two three".into(),
                                language: None,
                            }),
                        }],
                    )),
                ];
                Ok(Box::new(TinyStream {
                    events: events.into_iter(),
                }))
            }
        }
        struct TinyStream {
            events: std::vec::IntoIter<cognition_capability_api::stream::OutputEvent>,
        }
        impl cognition_capability_api::stream::Stream for TinyStream {
            fn next(&mut self) -> Option<Result<cognition_capability_api::stream::OutputEvent>> {
                self.events.next().map(Ok)
            }
        }

        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/g", "r", Operation::Generate),
            Arc::new(StreamingGen),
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
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "hi".into(),
                language: None,
            }),
        );
        let mut deltas = Vec::new();
        let mut finals = 0;
        while let Some(item) = stream.next() {
            match item.unwrap() {
                OutputEvent::Partial(j) => {
                    // Delta partials carry the inner event under
                    // the "delta" key (Phase 5c schema).
                    if let Some(delta) = j.get("delta") {
                        deltas.push(delta.clone());
                    }
                }
                OutputEvent::Final(_) => finals += 1,
                _ => {}
            }
        }
        assert_eq!(deltas.len(), 3);
        assert_eq!(deltas[0]["token"], serde_json::Value::from("one"));
        assert_eq!(deltas[1]["token"], serde_json::Value::from("two"));
        assert_eq!(deltas[2]["token"], serde_json::Value::from("three"));
        assert_eq!(finals, 1);
    }

    #[test]
    fn generate_stage_without_stream_support_falls_back_to_buffered() {
        // FixedText impls generate() but NOT generate_stream —
        // executor should fall through to the buffered path.
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/g", "r", Operation::Generate),
            Arc::new(FixedText("buffered response".into())),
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
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "hi".into(),
                language: None,
            }),
        );
        // Fallback path: one buffered Partial with "output" key
        // (not "delta") + Final.
        let e1 = match stream.next().unwrap().unwrap() {
            OutputEvent::Partial(j) => j,
            other => panic!("got {other:?}"),
        };
        assert!(e1.get("output").is_some());
        assert!(e1.get("delta").is_none());
        match stream.next().unwrap().unwrap() {
            OutputEvent::Final(_) => {}
            other => panic!("got {other:?}"),
        }
        assert!(stream.next().is_none());
    }

    #[test]
    fn missing_adapter_at_any_stage_surfaces_no_match_error() {
        let registry = AdapterRegistry::new(); // empty
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "t",
                StageBinding::PipelineInput,
                "teg:model/absent",
                "r",
                Operation::Transform,
            )],
            zero_copy_boundaries: vec![],
        };
        let mut stream = StreamingPipelineExecutor::new(&registry).run(
            &plan,
            Value::Text(Text {
                content: "".into(),
                language: None,
            }),
        );
        match stream.next().unwrap() {
            Err(CapabilityError::NoMatch(_)) => {}
            other => panic!("got {other:?}"),
        }
    }
}
