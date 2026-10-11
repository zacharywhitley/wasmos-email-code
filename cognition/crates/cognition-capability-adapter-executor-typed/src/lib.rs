//! Typed-I/O multi-op pipeline executor.
//!
//! Extends the shipped
//! [`cognition_capability_adapter_executor::PipelineExecutor`]
//! (Value-in/Value-out only) with per-op routing between stages
//! that produce non-Value results.  First supported pattern:
//! **Detect → Classify** with region cropping.
//!
//! # Supported combinations
//!
//! | Stage N       | Stage N+1     | Routing |
//! |---------------|---------------|---------|
//! | Detect (Image)| Classify      | Crop pipeline input to each `Region::Box2D`, invoke Classify per crop, emit `Vec<(DetectedObject, Classification)>` |
//! | Generate      | Generate      | Value-in Value-out passthrough (mirror of the base executor) |
//! | Generate      | Transform     | Same |
//! | Transform     | Generate      | Same |
//! | Transform     | Transform     | Same |
//! | Detect (Image)| End-of-pipe   | Return `PipelineOutput::Detection` |
//! | Classify      | End-of-pipe   | Return `PipelineOutput::Classification` |
//! | Embed         | End-of-pipe   | Return `PipelineOutput::Embedding` |
//!
//! Anything else surfaces
//! [`cognition_capability_api::CapabilityError::Invariant`]
//! naming the stage pair — an honest scope-close rather than
//! silent wrong behavior.
//!
//! # Rgb8 constraint
//!
//! The Detect → Classify crop path currently supports `Rgb8`
//! `Value::Image` inputs only (the format the two shipped image
//! adapters both accept).  Rgba8 / Gray8 are natural extensions
//! when a caller wants them.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_adapter_registry::AdapterRegistry;
use cognition_capability_api::{
    invoke::NamedValue,
    operation::Operation,
    pipeline::{PipelinePlan, StageBinding},
    request::{
        ClassifyRequest, DetectRequest, EmbedRequest, GenerateRequest, TransformRequest,
    },
    result::{Classification, DetectedObject, Detection, Embedding, Region},
    value::{Buffer, Image, PixelFormat, Value},
    CapabilityError, Cognition, Result,
};

/// Typed-I/O executor.  Holds an `AdapterRegistry` reference; no
/// mutable state.
pub struct TypedPipelineExecutor<'r> {
    registry: &'r AdapterRegistry,
}

/// Typed output of one stage.  Stored per-stage so downstream
/// stages can pick the shape they want.
#[derive(Debug, Clone)]
pub enum StageOutput {
    /// Value output (Generate / Transform stages).
    Value(Value),
    /// Detection output (Detect stages).
    Detection(Detection),
    /// Classification output (Classify stages).
    Classification(Classification),
    /// Embedding output (Embed stages).
    Embedding(Embedding),
    /// Fan-out — a Detect→Classify combination emits one
    /// (object, classification) pair per detected region.
    ObjectClassifications(Vec<(DetectedObject, Classification)>),
}

/// Return type of [`TypedPipelineExecutor::run`].  The final
/// stage's typed output.
pub type PipelineOutput = StageOutput;

impl<'r> TypedPipelineExecutor<'r> {
    /// Build the executor over a registry.
    pub fn new(registry: &'r AdapterRegistry) -> Self {
        Self { registry }
    }

    /// Execute `plan` starting from `input`, returning the last
    /// stage's typed output.
    pub fn run(&self, plan: &PipelinePlan, input: Value) -> Result<PipelineOutput> {
        if plan.stages.is_empty() {
            return Ok(StageOutput::Value(input));
        }

        let mut outputs: Vec<StageOutput> = Vec::with_capacity(plan.stages.len());

        for (stage_idx, stage) in plan.stages.iter().enumerate() {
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

            // Resolve this stage's input source into a typed
            // handle we can dispatch against.
            let stage_input = self.resolve_input(stage_idx, &stage.binding, &input, &outputs)?;

            // Dispatch by (operation, prior-stage shape).
            let output = self.dispatch(
                stage_idx,
                &stage.label,
                plan_ref,
                &adapter,
                stage_input,
                &input,
            )?;

            outputs.push(output);
        }

        Ok(outputs.pop().expect("non-empty plan checked above"))
    }

    fn resolve_input<'a>(
        &self,
        stage_idx: usize,
        binding: &StageBinding,
        pipeline_input: &'a Value,
        prior_outputs: &'a [StageOutput],
    ) -> Result<StageInput<'a>> {
        match binding {
            StageBinding::PipelineInput => Ok(StageInput::PipelineInput(pipeline_input)),
            StageBinding::StageOutput { stage } => {
                let idx = *stage as usize;
                if idx >= stage_idx {
                    return Err(CapabilityError::Invariant(format!(
                        "stage {stage_idx} binds to stage {idx}, which is at or after itself"
                    )));
                }
                Ok(StageInput::PriorStage(&prior_outputs[idx]))
            }
        }
    }

    fn dispatch(
        &self,
        stage_idx: usize,
        label: &str,
        plan_ref: &cognition_capability_api::resolver::ExecutionPlan,
        adapter: &std::sync::Arc<dyn Cognition + Send + Sync>,
        stage_input: StageInput<'_>,
        pipeline_input: &Value,
    ) -> Result<StageOutput> {
        match plan_ref.operation {
            Operation::Generate => {
                let value_input = stage_input.into_value(stage_idx, label)?;
                let req = GenerateRequest {
                    context: vec![NamedValue {
                        name: default_context_slot(&value_input),
                        value: value_input,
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
                Ok(StageOutput::Value(adapter.generate(req)?))
            }
            Operation::Transform => {
                let value_input = stage_input.into_value(stage_idx, label)?;
                let req = TransformRequest {
                    input: value_input,
                    instruction: parse_instruction_from_options(&plan_ref.options),
                    model: Some(plan_ref.model_id.clone()),
                    options: plan_ref.options.clone(),
                };
                Ok(StageOutput::Value(adapter.transform(req)?))
            }
            Operation::Detect => {
                let value_input = stage_input.into_value(stage_idx, label)?;
                let req = DetectRequest {
                    input: value_input,
                    model: Some(plan_ref.model_id.clone()),
                    options: plan_ref.options.clone(),
                };
                Ok(StageOutput::Detection(adapter.detect(req)?))
            }
            Operation::Embed => {
                let value_input = stage_input.into_value(stage_idx, label)?;
                let req = EmbedRequest {
                    input: value_input,
                    model: Some(plan_ref.model_id.clone()),
                    options: plan_ref.options.clone(),
                    space: None,
                };
                Ok(StageOutput::Embedding(adapter.embed(req)?))
            }
            Operation::Classify => {
                // Classify has two dispatch shapes:
                //   1. Stage input is a plain Value::Image →
                //      single classify call.
                //   2. Stage input is a prior stage's Detection
                //      → crop the pipeline input to each region
                //      and classify per crop.
                match &stage_input {
                    StageInput::PriorStage(StageOutput::Detection(det)) => {
                        classify_per_region(
                            stage_idx,
                            label,
                            plan_ref,
                            adapter,
                            det,
                            pipeline_input,
                        )
                    }
                    _ => {
                        let value_input = stage_input.into_value(stage_idx, label)?;
                        let req = ClassifyRequest {
                            input: value_input,
                            model: Some(plan_ref.model_id.clone()),
                            options: plan_ref.options.clone(),
                        };
                        Ok(StageOutput::Classification(adapter.classify(req)?))
                    }
                }
            }
            other => Err(CapabilityError::Invariant(format!(
                "stage {stage_idx} `{label}`: operation {other:?} not yet supported \
                 by the typed executor. Extension is a per-op routing addition."
            ))),
        }
    }
}

/// Handle to the input a stage should consume — either the
/// pipeline's top-level input or a prior stage's typed output.
#[derive(Debug, Clone, Copy)]
enum StageInput<'a> {
    PipelineInput(&'a Value),
    PriorStage(&'a StageOutput),
}

impl StageInput<'_> {
    /// Extract a plain `Value` for a stage that needs one.
    /// Only certain prior-stage shapes have a natural coercion
    /// (Value → Value, and nothing else).  Rejects mismatched
    /// shapes with a clear error.
    fn into_value(self, stage_idx: usize, label: &str) -> Result<Value> {
        match self {
            StageInput::PipelineInput(v) => Ok(v.clone()),
            StageInput::PriorStage(StageOutput::Value(v)) => Ok(v.clone()),
            StageInput::PriorStage(other) => Err(CapabilityError::Invariant(format!(
                "stage {stage_idx} `{label}`: expected a Value-shaped stage input, \
                 got {:?} — the typed executor doesn't yet route this shape. \
                 Add per-op routing here if this pair should be supported.",
                other_variant_name(other)
            ))),
        }
    }
}

fn other_variant_name(out: &StageOutput) -> &'static str {
    match out {
        StageOutput::Value(_) => "Value",
        StageOutput::Detection(_) => "Detection",
        StageOutput::Classification(_) => "Classification",
        StageOutput::Embedding(_) => "Embedding",
        StageOutput::ObjectClassifications(_) => "ObjectClassifications",
    }
}

// ── Detect → Classify routing ──────────────────────────

fn classify_per_region(
    stage_idx: usize,
    label: &str,
    plan_ref: &cognition_capability_api::resolver::ExecutionPlan,
    adapter: &std::sync::Arc<dyn Cognition + Send + Sync>,
    detection: &Detection,
    pipeline_input: &Value,
) -> Result<StageOutput> {
    let image = match pipeline_input {
        Value::Image(img) => img,
        other => {
            return Err(CapabilityError::Invariant(format!(
                "stage {stage_idx} `{label}` (Detect→Classify): pipeline input must be \
                 Value::Image for region cropping, got {:?}",
                other.modality()
            )));
        }
    };
    require_rgb8(image, stage_idx, label)?;
    let source_bytes = image.data.as_bytes().ok_or_else(|| {
        CapabilityError::Invariant(format!(
            "stage {stage_idx} `{label}` (Detect→Classify): pipeline image data is External"
        ))
    })?;

    let mut pairs = Vec::with_capacity(detection.objects.len());
    for object in &detection.objects {
        let (x, y, w, h) = match &object.region {
            Region::Box2D(b) => (b.x, b.y, b.width, b.height),
            _ => continue, // non-Box2D regions skipped
        };
        let crop = crop_image_rgb8(source_bytes, image.width, image.height, x, y, w, h)
            .map_err(|e| CapabilityError::Invariant(format!(
                "stage {stage_idx} `{label}` (Detect→Classify) crop: {e}"
            )))?;
        let cropped_value = Value::Image(Image {
            data: Buffer::from_vec(crop.pixels),
            format: PixelFormat::Rgb8,
            width: crop.width,
            height: crop.height,
            channels: 3,
            color_space: image.color_space,
        });
        let req = ClassifyRequest {
            input: cropped_value,
            model: Some(plan_ref.model_id.clone()),
            options: plan_ref.options.clone(),
        };
        let classification = adapter.classify(req)?;
        pairs.push((object.clone(), classification));
    }
    Ok(StageOutput::ObjectClassifications(pairs))
}

struct CroppedImage {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
}

fn crop_image_rgb8(
    source: &[u8],
    src_w: u32,
    src_h: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> core::result::Result<CroppedImage, String> {
    // Clamp region to source bounds; round to integer pixels.
    let x0 = x.max(0.0).round() as u32;
    let y0 = y.max(0.0).round() as u32;
    let x1 = ((x + w).min(src_w as f32)).round() as u32;
    let y1 = ((y + h).min(src_h as f32)).round() as u32;
    if x1 <= x0 || y1 <= y0 {
        return Err(format!(
            "empty crop after clamp: x=[{x0},{x1}) y=[{y0},{y1}) src={src_w}x{src_h} \
             requested x={x} y={y} w={w} h={h}"
        ));
    }
    let cw = x1 - x0;
    let ch = y1 - y0;
    let expected_source_len = (src_w as usize) * (src_h as usize) * 3;
    if source.len() != expected_source_len {
        return Err(format!(
            "source image byte length {} does not match {}x{}x3 = {}",
            source.len(),
            src_w,
            src_h,
            expected_source_len
        ));
    }
    let mut out = Vec::with_capacity((cw as usize) * (ch as usize) * 3);
    for row in y0..y1 {
        let start = ((row as usize) * (src_w as usize) + (x0 as usize)) * 3;
        let end = start + (cw as usize) * 3;
        out.extend_from_slice(&source[start..end]);
    }
    Ok(CroppedImage {
        pixels: out,
        width: cw,
        height: ch,
    })
}

fn require_rgb8(image: &Image, stage_idx: usize, label: &str) -> Result<()> {
    if image.format == PixelFormat::Rgb8 {
        Ok(())
    } else {
        Err(CapabilityError::Invariant(format!(
            "stage {stage_idx} `{label}` (Detect→Classify): source image must be Rgb8, \
             got {:?}",
            image.format
        )))
    }
}

fn default_context_slot(v: &Value) -> String {
    match v {
        Value::Text(_) => "prompt".to_string(),
        _ => "input".to_string(),
    }
}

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
            ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
            ModelArtifact, ModelDescriptor, OutputDescriptor, ParameterSchema, Precision,
        },
        invoke::InvocationOptions,
        operation::{Modality, Operation},
        pipeline::{PipelineStagePlan, StageBinding},
        result::{Box2D, ClassPrediction, DetectedObject, Detection, Region},
        resolver::ExecutionPlan,
        value::{Buffer, ColorSpace, Text, PixelFormat},
    };
    use std::sync::{Arc, Mutex};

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

    // Test-only Cognition impls.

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
        calls: Mutex<Vec<(u32, u32)>>, // width x height of each classify input
    }

    impl Cognition for FixedClassify {
        fn classify(&self, req: ClassifyRequest) -> Result<Classification> {
            if let Value::Image(img) = &req.input {
                self.calls.lock().unwrap().push((img.width, img.height));
            }
            Ok(Classification {
                predictions: vec![ClassPrediction {
                    label: self.label.clone(),
                    score: 0.99,
                }],
            })
        }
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

    #[test]
    fn empty_plan_returns_input_wrapped_in_value_output() {
        let registry = AdapterRegistry::new();
        let out = TypedPipelineExecutor::new(&registry)
            .run(
                &PipelinePlan {
                    name: None,
                    stages: vec![],
                    zero_copy_boundaries: vec![],
                },
                image_rgb8(4, 4),
            )
            .unwrap();
        match out {
            StageOutput::Value(Value::Image(_)) => {}
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn single_detect_stage_returns_detection() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect {
                objects: vec![DetectedObject {
                    label: "person".into(),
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
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "det",
                StageBinding::PipelineInput,
                "teg:model/det",
                "r",
                Operation::Detect,
            )],
            zero_copy_boundaries: vec![],
        };
        let out = TypedPipelineExecutor::new(&registry)
            .run(&plan, image_rgb8(64, 64))
            .unwrap();
        match out {
            StageOutput::Detection(d) => {
                assert_eq!(d.objects.len(), 1);
                assert_eq!(d.objects[0].label, "person");
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn detect_then_classify_crops_and_classifies_each_region() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect {
                objects: vec![
                    DetectedObject {
                        label: "person".into(),
                        score: 0.9,
                        region: Region::Box2D(Box2D {
                            x: 10.0,
                            y: 20.0,
                            width: 30.0,
                            height: 40.0,
                        }),
                        id: None,
                        is_thing: None,
                    },
                    DetectedObject {
                        label: "dog".into(),
                        score: 0.8,
                        region: Region::Box2D(Box2D {
                            x: 100.0,
                            y: 100.0,
                            width: 20.0,
                            height: 20.0,
                        }),
                        id: None,
                        is_thing: None,
                    },
                ],
            }),
        );
        let classify = Arc::new(FixedClassify {
            label: "clothed".into(),
            calls: Mutex::new(Vec::new()),
        });
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            classify.clone() as Arc<dyn Cognition + Send + Sync>,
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
        let out = TypedPipelineExecutor::new(&registry)
            .run(&plan, image_rgb8(200, 200))
            .unwrap();
        match out {
            StageOutput::ObjectClassifications(pairs) => {
                assert_eq!(pairs.len(), 2);
                assert_eq!(pairs[0].0.label, "person");
                assert_eq!(pairs[0].1.predictions[0].label, "clothed");
                assert_eq!(pairs[1].0.label, "dog");
            }
            other => panic!("got {other:?}"),
        }
        // Verify the two crops matched the requested boxes' dims.
        let calls = classify.calls.lock().unwrap();
        assert_eq!(calls[0], (30, 40));
        assert_eq!(calls[1], (20, 20));
    }

    #[test]
    fn detect_then_classify_skips_non_box2d_regions() {
        use cognition_capability_api::result::TextSpan;
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect {
                objects: vec![
                    DetectedObject {
                        label: "span".into(),
                        score: 0.9,
                        region: Region::Span(TextSpan { start: 0, end: 5 }),
                        id: None,
                        is_thing: None,
                    },
                    DetectedObject {
                        label: "box".into(),
                        score: 0.8,
                        region: Region::Box2D(Box2D {
                            x: 0.0,
                            y: 0.0,
                            width: 10.0,
                            height: 10.0,
                        }),
                        id: None,
                        is_thing: None,
                    },
                ],
            }),
        );
        let classify = Arc::new(FixedClassify {
            label: "ok".into(),
            calls: Mutex::new(Vec::new()),
        });
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            classify.clone() as Arc<dyn Cognition + Send + Sync>,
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
        let out = TypedPipelineExecutor::new(&registry)
            .run(&plan, image_rgb8(20, 20))
            .unwrap();
        match out {
            StageOutput::ObjectClassifications(pairs) => {
                assert_eq!(pairs.len(), 1);
                assert_eq!(pairs[0].0.label, "box");
            }
            other => panic!("got {other:?}"),
        }
        assert_eq!(classify.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn crop_clamps_to_source_bounds() {
        // Region extends past image edge; crop should clamp.
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect {
                objects: vec![DetectedObject {
                    label: "big".into(),
                    score: 0.9,
                    region: Region::Box2D(Box2D {
                        x: 5.0,
                        y: 5.0,
                        width: 100.0, // extends way past image edge
                        height: 100.0,
                    }),
                    id: None,
                    is_thing: None,
                }],
            }),
        );
        let classify = Arc::new(FixedClassify {
            label: "x".into(),
            calls: Mutex::new(Vec::new()),
        });
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            classify.clone() as Arc<dyn Cognition + Send + Sync>,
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
        TypedPipelineExecutor::new(&registry)
            .run(&plan, image_rgb8(30, 30))
            .unwrap();
        // Crop clamped to 25 x 25 (30 - 5 offset).
        let calls = classify.calls.lock().unwrap();
        assert_eq!(calls[0], (25, 25));
    }

    #[test]
    fn detect_then_classify_rejects_non_rgb8_pipeline_input() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect {
                objects: vec![DetectedObject {
                    label: "x".into(),
                    score: 0.9,
                    region: Region::Box2D(Box2D {
                        x: 0.0,
                        y: 0.0,
                        width: 5.0,
                        height: 5.0,
                    }),
                    id: None,
                    is_thing: None,
                }],
            }),
        );
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            Arc::new(FixedClassify {
                label: "x".into(),
                calls: Mutex::new(Vec::new()),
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
        // Rgba8 input — unsupported for the crop path.
        let img = Value::Image(Image {
            data: Buffer::from_vec(vec![0u8; 10 * 10 * 4]),
            format: PixelFormat::Rgba8,
            width: 10,
            height: 10,
            channels: 4,
            color_space: ColorSpace::SRgb,
        });
        let err = TypedPipelineExecutor::new(&registry).run(&plan, img).unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn value_shape_mismatch_between_stages_is_invariant() {
        // Stage 0 is Detect (outputs Detection), stage 1 is
        // Transform (needs a Value).  Detection isn't
        // Value-shaped — must fail.
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect { objects: vec![] }),
        );
        registry.register(
            descriptor("teg:model/tr", "r", Operation::Transform),
            Arc::new(FixedText("x".into())),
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
                    "tr",
                    StageBinding::StageOutput { stage: 0 },
                    "teg:model/tr",
                    "r",
                    Operation::Transform,
                ),
            ],
            zero_copy_boundaries: vec![],
        };
        let err = TypedPipelineExecutor::new(&registry)
            .run(&plan, image_rgb8(4, 4))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn value_in_value_out_transform_chain_still_works() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/t1", "r", Operation::Transform),
            Arc::new(FixedText("step1".into())),
        );
        registry.register(
            descriptor("teg:model/t2", "r", Operation::Transform),
            Arc::new(FixedText("step2".into())),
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
        let out = TypedPipelineExecutor::new(&registry)
            .run(
                &plan,
                Value::Text(Text {
                    content: "input".into(),
                    language: None,
                }),
            )
            .unwrap();
        match out {
            StageOutput::Value(Value::Text(t)) => assert_eq!(t.content, "step2"),
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn missing_adapter_yields_no_match() {
        let registry = AdapterRegistry::new();
        let plan = PipelinePlan {
            name: None,
            stages: vec![stage_plan(
                "det",
                StageBinding::PipelineInput,
                "teg:model/absent",
                "r",
                Operation::Detect,
            )],
            zero_copy_boundaries: vec![],
        };
        let err = TypedPipelineExecutor::new(&registry)
            .run(&plan, image_rgb8(4, 4))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }

    #[test]
    fn crop_pixel_data_preserved() {
        // Build a source image with distinctive pixels so we can
        // verify the crop's bytes exactly.
        let mut source = Vec::with_capacity(16 * 16 * 3);
        for y in 0..16 {
            for x in 0..16 {
                source.push(x as u8);
                source.push(y as u8);
                source.push(0);
            }
        }
        let cropped = crop_image_rgb8(&source, 16, 16, 4.0, 4.0, 4.0, 4.0).unwrap();
        assert_eq!(cropped.width, 4);
        assert_eq!(cropped.height, 4);
        // First cropped pixel is source (x=4, y=4) → (4, 4, 0).
        assert_eq!(cropped.pixels[0], 4);
        assert_eq!(cropped.pixels[1], 4);
        assert_eq!(cropped.pixels[2], 0);
        // Last cropped pixel is source (x=7, y=7).
        let last = cropped.pixels.len() - 3;
        assert_eq!(cropped.pixels[last], 7);
        assert_eq!(cropped.pixels[last + 1], 7);
    }

    #[test]
    fn empty_crop_after_clamp_yields_invariant() {
        // Box entirely outside the source image.
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FixedDetect {
                objects: vec![DetectedObject {
                    label: "gone".into(),
                    score: 0.9,
                    region: Region::Box2D(Box2D {
                        x: 100.0,
                        y: 100.0,
                        width: 5.0,
                        height: 5.0,
                    }),
                    id: None,
                    is_thing: None,
                }],
            }),
        );
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            Arc::new(FixedClassify {
                label: "x".into(),
                calls: Mutex::new(Vec::new()),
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
        let err = TypedPipelineExecutor::new(&registry)
            .run(&plan, image_rgb8(20, 20))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }
}
