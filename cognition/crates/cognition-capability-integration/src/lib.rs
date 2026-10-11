//! End-to-end integration tests + demo scenarios for the
//! Cognition capability API.
//!
//! Every test wires actual adapter crates through
//! `AdapterRegistry` + one of the pipeline executors.  Uses
//! deterministic test-only Cognition impls for the primitive
//! ops (embed / detect / generate) so tests reproduce anywhere
//! — the point is to exercise the composition, not the
//! underlying inference.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

/// Test-only Cognition impls used across the integration
/// scenarios below.  Exposed so consumers of this crate (a
/// caller building a similar test harness for their own
/// pipeline) can reuse them.
pub mod fakes;

/// Registry-population helpers — one per typical scenario.
pub mod scenarios;

#[cfg(test)]
mod tests {
    use crate::fakes::*;
    use cognition_capability_adapter_executor::PipelineExecutor;
    use cognition_capability_adapter_executor_typed::{StageOutput, TypedPipelineExecutor};
    use cognition_capability_adapter_registry::AdapterRegistry;
    use cognition_capability_api::{
        descriptor::{
            ArtifactFormat, ArtifactLocation, CapabilityDescriptor, Digest, InputDescriptor,
            ModelArtifact, ModelDescriptor, OutputDescriptor, ParameterSchema, Precision,
        },
        invoke::InvocationOptions,
        operation::{Modality, Operation},
        pipeline::{PipelineStagePlan, StageBinding},
        request::{EmbedRequest, EstimateRequest, ExtractRequest, RankRequest, RetrieveRequest},
        resolver::ExecutionPlan,
        value::{Buffer, ColorSpace, Image, PixelFormat, Text, Value},
        Cognition,
    };
    use cognition_capability_api::pipeline::PipelinePlan;
    use std::sync::Arc;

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

    // ── Scenario: rank ordering ──────────────────────

    #[test]
    fn scenario_rank_orders_candidates_by_cosine_over_deterministic_embedder() {
        use cognition_capability_adapter_rank_cosine::CosineRankAdapter;

        // Deterministic embedder: query "cat" → (1,0,0),
        // candidates "cat"/"kitten"/"dog"/"planet" pin to
        // varying angles.
        let sp = space("m", "r", 3);
        let embedder = Arc::new(FakeEmbedder::from_pairs(vec![
            ("cat".into(), vec![1.0, 0.0, 0.0], sp.clone()),
            ("kitten".into(), vec![0.9, 0.1, 0.0], sp.clone()),
            ("dog".into(), vec![0.6, 0.3, 0.0], sp.clone()),
            ("planet".into(), vec![0.0, 1.0, 0.0], sp.clone()),
        ]));
        let ranker = CosineRankAdapter::new(embedder);
        let out = ranker
            .rank(RankRequest {
                query: text("cat"),
                candidates: vec![
                    text("dog"),
                    text("planet"),
                    text("kitten"),
                    text("cat"),
                ],
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        // Expected order: cat (idx 3), kitten (idx 2), dog
        // (idx 0), planet (idx 1).
        let idxs: Vec<u32> = out.items.iter().map(|i| i.candidate_index).collect();
        assert_eq!(idxs, vec![3, 2, 0, 1]);
    }

    // ── Scenario: retrieve → rank chain ─────────────

    #[test]
    fn scenario_retrieve_then_rank_prefer_relevant_docs() {
        use cognition_capability_adapter_rank_cosine::CosineRankAdapter;
        use cognition_capability_adapter_retrieve_inmem::{
            CorpusEntry, InMemoryCorpus, InMemoryRetrieveAdapter,
        };
        use std::collections::HashMap;

        let sp = space("m", "r", 3);
        // Corpus: doc-1 close to query, doc-2 orthogonal.
        let mut corpora = HashMap::new();
        corpora.insert(
            "inmem://docs".to_string(),
            InMemoryCorpus {
                entries: vec![
                    CorpusEntry {
                        id: "doc-1".into(),
                        value: Some(text("cat facts")),
                        embedding: vec![1.0, 0.0, 0.0],
                    },
                    CorpusEntry {
                        id: "doc-2".into(),
                        value: Some(text("planet facts")),
                        embedding: vec![0.0, 1.0, 0.0],
                    },
                ],
                space: sp.clone(),
            },
        );
        let embedder = Arc::new(FakeEmbedder::from_pairs(vec![(
            "cat".into(),
            vec![1.0, 0.0, 0.0],
            sp.clone(),
        )]));
        let retriever = InMemoryRetrieveAdapter::new(embedder, corpora);
        let hits = retriever
            .retrieve(RetrieveRequest {
                query: text("cat"),
                corpus: "inmem://docs".into(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(hits.hits.len(), 2);
        assert_eq!(hits.hits[0].id, "doc-1");
        assert!(hits.hits[0].score > hits.hits[1].score);
    }

    // ── Scenario: extract from generator output ────

    #[test]
    fn scenario_extract_pulls_structure_from_generator() {
        use cognition_capability_adapter_extract_generate::ExtractViaGenerateAdapter;
        let gen = Arc::new(FakeGenerator::new(r#"{"name":"Zaphod","planet":"Betelgeuse"}"#));
        let extractor = ExtractViaGenerateAdapter::new(gen);
        let out = extractor
            .extract(ExtractRequest {
                input: text("Zaphod hails from Betelgeuse."),
                schema: serde_json::json!({
                    "type":"object",
                    "required": ["name","planet"],
                    "properties": {
                        "name": {"type":"string"},
                        "planet": {"type":"string"}
                    }
                }),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(out.value["name"], serde_json::Value::from("Zaphod"));
        assert_eq!(out.value["planet"], serde_json::Value::from("Betelgeuse"));
    }

    // ── Scenario: detect → classify with typed executor ──

    #[test]
    fn scenario_detect_then_classify_via_typed_executor() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/det", "r", Operation::Detect),
            Arc::new(FakeDetector::new(vec![
                fake_box_object("person", 0.9, 10.0, 20.0, 30.0, 40.0),
                fake_box_object("dog", 0.8, 100.0, 100.0, 20.0, 20.0),
            ])),
        );
        registry.register(
            descriptor("teg:model/cls", "r", Operation::Classify),
            Arc::new(FakeClassifier::fixed_label("action")),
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
                assert_eq!(pairs[0].1.predictions[0].label, "action");
                assert_eq!(pairs[1].0.label, "dog");
            }
            other => panic!("got {other:?}"),
        }
    }

    // ── Scenario: segment/track/estimate all wrap the same detector ──
    //
    // This scenario exercises the three retired placeholders on
    // purpose — it's the smoke test that proves the fallback
    // wiring still works after the real substrate adapters
    // (segment-composed / track-bytetrack / estimate-*)
    // landed 2026-09-27.  Callers migrating from placeholders
    // register the real adapter in place of these; see the
    // trait-migration paragraph on each placeholder's Cargo.toml.

    #[test]
    #[allow(deprecated)]
    fn scenario_detector_powers_segment_track_estimate_alike() {
        use cognition_capability_adapter_estimate_count::EstimateCountAdapter;
        use cognition_capability_adapter_segment_from_detect::SegmentFromDetectAdapter;
        use cognition_capability_adapter_track_per_frame::PerFrameTrackAdapter;
        use cognition_capability_api::request::{DetectRequest, SegmentRequest, TrackRequest};

        // One detector, three ops.
        let detector: Arc<dyn Cognition + Send + Sync> = Arc::new(FakeDetector::new(vec![
            fake_box_object("cat", 0.9, 0.0, 0.0, 10.0, 10.0),
            fake_box_object("cat", 0.8, 10.0, 10.0, 10.0, 10.0),
            fake_box_object("dog", 0.7, 20.0, 20.0, 10.0, 10.0),
        ]));

        let segmenter = SegmentFromDetectAdapter::new(Arc::clone(&detector));
        let tracker = PerFrameTrackAdapter::new(Arc::clone(&detector));
        let counter = EstimateCountAdapter::new(Arc::clone(&detector));

        let img = image_rgb8(50, 50);

        let seg_out = segmenter
            .segment(SegmentRequest {
                input: img.clone(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(seg_out.segments.len(), 3);

        // Direct detect via the trait — confirms sharing works.
        let _ = detector
            .detect(DetectRequest {
                input: img.clone(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();

        let mut session = tracker.track(None).unwrap();
        let tr_out = session
            .push(TrackRequest {
                frame: img.clone(),
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(tr_out.tracks.len(), 3);

        // Count with label-filter = "cat".
        let mut estimate_req = EstimateRequest {
            input: img,
            model: None,
            options: InvocationOptions::default(),
        };
        estimate_req.options = estimate_req
            .options
            .with_param("label-filter", serde_json::Value::String("cat".into()));
        let est = counter.estimate(estimate_req).unwrap();
        match est.value {
            cognition_capability_api::result::EstimateValue::Scalar(n) => {
                assert!((n - 2.0).abs() < 1e-6, "got {n}");
            }
            other => panic!("got {other:?}"),
        }
    }

    // ── Scenario: real substrate powers segment/track/estimate ──
    //
    // Companion to `scenario_detector_powers_segment_track_estimate_alike`
    // above.  That scenario uses the retired placeholders; this
    // one wires the real substrate adapters shipped in the
    // 2026-09-27 substrate replacement:
    //
    //   ComposedSegmentAdapter — SegmentBackend trait (fake here)
    //   ByteTrackAdapter — wraps a detect-capable Cognition
    //   DepthEstimateAdapter — DepthBackend trait (fake here)
    //
    // Proves the migration path — the AdapterRegistry gets real
    // adapters registered in place of placeholders and the
    // trait-consuming call sites are unchanged.

    #[test]
    fn scenario_real_substrate_powers_segment_track_estimate() {
        use cognition_capability_adapter_estimate_depth::{
            BackendImage as DepthImage, DepthBackend, DepthEstimateAdapter, DepthOutput,
        };
        use cognition_capability_adapter_segment_composed::{
            BackendImage as SegImage, BackendMask, BackendSegment, ComposedSegmentAdapter,
            SegmentBackend, SegmentPrompt,
        };
        use cognition_capability_adapter_track_bytetrack::ByteTrackAdapter;
        use cognition_capability_api::request::{
            DetectRequest, EstimateRequest, SegmentRequest, TrackRequest,
        };
        use cognition_capability_api::result::EstimateValue;

        // Fake SegmentBackend — emits a single 4×4 all-1 bitmap.
        struct FakeSegBackend;
        impl SegmentBackend for FakeSegBackend {
            fn run(
                &self,
                _image: SegImage<'_>,
                _prompts: &[SegmentPrompt],
            ) -> core::result::Result<Vec<BackendSegment>, String> {
                Ok(vec![BackendSegment {
                    label: Some("thing".into()),
                    score: Some(0.9),
                    is_thing: Some(true),
                    mask: BackendMask::Bitmap {
                        data: vec![1u8; 16],
                        width: 4,
                        height: 4,
                    },
                }])
            }
        }

        // Fake DepthBackend — emits a 4×4 constant-depth field.
        struct FakeDepthBackend;
        impl DepthBackend for FakeDepthBackend {
            fn run(
                &self,
                _image: DepthImage<'_>,
            ) -> core::result::Result<DepthOutput, String> {
                Ok(DepthOutput {
                    depth: vec![0.5f32; 16],
                    width: 4,
                    height: 4,
                    confidence_map: None,
                })
            }
        }

        // Fake detect for the track adapter — one box per push.
        let detector: Arc<dyn Cognition + Send + Sync> =
            Arc::new(FakeDetector::new(vec![fake_box_object(
                "person", 0.9, 10.0, 10.0, 20.0, 20.0,
            )]));

        // Real adapters, registered against the same AdapterRegistry
        // shape the placeholder scenario used.
        let segmenter =
            ComposedSegmentAdapter::new(Box::new(FakeSegBackend));
        let tracker = ByteTrackAdapter::new(Arc::clone(&detector));
        let depth = DepthEstimateAdapter::new(Box::new(FakeDepthBackend));

        let img = image_rgb8(4, 4);

        // segment — real ComposedSegmentAdapter emits one segment
        // per BackendSegment.
        let seg_out = segmenter
            .segment(SegmentRequest {
                input: img.clone(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(seg_out.segments.len(), 1);
        assert_eq!(seg_out.segments[0].label.as_deref(), Some("thing"));

        // track — real ByteTrackAdapter opens a session, push
        // emits tracked objects with `id`s.
        let mut session = tracker.track(None).unwrap();
        let track_out = session
            .push(TrackRequest {
                frame: img.clone(),
                options: InvocationOptions::default(),
            })
            .unwrap();
        // With min_hits=3 default, first push emits no tracks yet
        // (tentative-only) — that's still a valid outcome; assert
        // the trait method returns cleanly.
        let _ = track_out.tracks;

        // estimate (depth) — real DepthEstimateAdapter emits a
        // Field<Depth> as EstimateValue::Field.
        let est = depth
            .estimate(EstimateRequest {
                input: img.clone(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        match est.value {
            EstimateValue::Field(_) => {}
            other => panic!("expected EstimateValue::Field, got {other:?}"),
        }

        // Detect through the underlying detector — confirms the
        // wrapping detector still works alongside the tracker.
        let _ = detector
            .detect(DetectRequest {
                input: img.clone(),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
    }

    // ── Scenario: end-to-end via AdapterRegistry + PipelineExecutor ──

    #[test]
    fn scenario_transform_then_generate_via_registry_and_executor() {
        let mut registry = AdapterRegistry::new();
        registry.register(
            descriptor("teg:model/t", "r", Operation::Transform),
            Arc::new(FakeTransformer::responding("[transformed]")),
        );
        registry.register(
            descriptor("teg:model/g", "r", Operation::Generate),
            Arc::new(FakeGenerator::new("[generated final]")),
        );
        let plan = PipelinePlan {
            name: None,
            stages: vec![
                stage_plan(
                    "t",
                    StageBinding::PipelineInput,
                    "teg:model/t",
                    "r",
                    Operation::Transform,
                ),
                stage_plan(
                    "g",
                    StageBinding::StageOutput { stage: 0 },
                    "teg:model/g",
                    "r",
                    Operation::Generate,
                ),
            ],
            zero_copy_boundaries: vec![],
        };
        let out = PipelineExecutor::new(&registry)
            .run(
                &plan,
                Value::Text(Text {
                    content: "hi".into(),
                    language: None,
                }),
            )
            .unwrap();
        match out {
            Value::Text(t) => assert_eq!(t.content, "[generated final]"),
            other => panic!("got {other:?}"),
        }
    }

    // ── helpers ────

    fn text(s: &str) -> Value {
        Value::Text(Text {
            content: s.into(),
            language: None,
        })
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

    fn space(model: &str, revision: &str, dim: u32) -> cognition_capability_api::result::EmbeddingSpace {
        cognition_capability_api::result::EmbeddingSpace {
            model: model.into(),
            revision: revision.into(),
            dimension: dim,
            normalization: cognition_capability_api::result::Normalization::L2,
        }
    }

    fn fake_box_object(
        label: &str,
        score: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> cognition_capability_api::result::DetectedObject {
        cognition_capability_api::result::DetectedObject {
            label: label.into(),
            score,
            region: cognition_capability_api::result::Region::Box2D(
                cognition_capability_api::result::Box2D {
                    x,
                    y,
                    width: w,
                    height: h,
                },
            ),
            id: None,
            is_thing: None,
        }
    }

    // Suppress unused-import warnings from scenarios module.
    #[allow(dead_code)]
    fn _touch_scenarios() {
        use crate::scenarios as _;
    }

    // ── 2026-09-28 scenarios wiring the newly-shipped detect /
    //    embed adapters through the AdapterRegistry.  Each proves
    //    the adapter is registry-discoverable via its scenarios::
    //    helper and returns a well-formed CapabilityResult when
    //    invoked through the Cognition trait — the substrate
    //    discovery contract for downstream harnesses that will
    //    later plug real ORT backends behind the same scenario
    //    helpers. ──

    #[test]
    fn scenario_panoptic_detect_registers_and_returns_is_thing() {
        use cognition_capability_adapter_detect_panoptic::RawPanopticDetection;
        use cognition_capability_api::request::DetectRequest;

        let mut registry = AdapterRegistry::new();
        crate::scenarios::register_panoptic_detect(
            &mut registry,
            "teg:model/panoptic",
            "r",
            vec![
                // COCO Panoptic: category_id 0 = "person" (a
                // "thing"); 100+ maps to "stuff" (backgrounds).
                RawPanopticDetection {
                    label: "person".into(),
                    category_id: 0,
                    confidence: 0.9,
                    pixel_x: 10.0,
                    pixel_y: 20.0,
                    pixel_width: 30.0,
                    pixel_height: 40.0,
                },
                RawPanopticDetection {
                    label: "sky".into(),
                    category_id: 119, // "sky-other" — stuff
                    confidence: 0.85,
                    pixel_x: 0.0,
                    pixel_y: 0.0,
                    pixel_width: 100.0,
                    pixel_height: 20.0,
                },
            ],
        );
        let (_desc, adapter) = registry.get("teg:model/panoptic", "r").unwrap();
        let det = adapter
            .detect(DetectRequest {
                input: image_rgb8(100, 100),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap();
        assert_eq!(det.objects.len(), 2);
        assert_eq!(det.objects[0].label, "person");
        assert_eq!(det.objects[0].is_thing, Some(true));
        assert_eq!(det.objects[1].label, "sky");
        assert_eq!(det.objects[1].is_thing, Some(false));
    }

    #[test]
    fn scenario_dinov2_embed_registers_and_returns_384_dim() {
        let mut registry = AdapterRegistry::new();
        crate::scenarios::register_dinov2_embed_small(
            &mut registry,
            "teg:model/dinov2-small",
            "sha256:aa",
        );
        let (_desc, adapter) = registry.get("teg:model/dinov2-small", "sha256:aa").unwrap();
        let emb = adapter
            .embed(EmbedRequest {
                input: image_rgb8(64, 64),
                model: None,
                options: InvocationOptions::default(),
                space: None,
            })
            .unwrap();
        assert_eq!(emb.vector.shape, vec![384u64]);
        assert_eq!(emb.vector.dtype, "f32");
        assert_eq!(emb.space.dimension, 384);
    }

    #[test]
    fn scenario_open_vocab_detect_registers_and_tags_by_prompt_index() {
        use cognition_capability_adapter_detect_open_vocab::RawOpenVocabDetection;
        use cognition_capability_api::request::DetectRequest;

        let mut registry = AdapterRegistry::new();
        crate::scenarios::register_open_vocab_detect(
            &mut registry,
            "teg:model/yolo-world-s",
            "r",
            vec![RawOpenVocabDetection {
                prompt_class_index: 1, // -> "cat"
                confidence: 0.87,
                pixel_x: 10.0,
                pixel_y: 20.0,
                pixel_width: 30.0,
                pixel_height: 40.0,
            }],
        );
        let (_desc, adapter) = registry.get("teg:model/yolo-world-s", "r").unwrap();
        let mut opts = InvocationOptions::default();
        opts.parameters.insert(
            "labels".into(),
            serde_json::json!(["dog", "cat", "bird"]),
        );
        let det = adapter
            .detect(DetectRequest {
                input: image_rgb8(200, 200),
                model: None,
                options: opts,
            })
            .unwrap();
        assert_eq!(det.objects.len(), 1);
        assert_eq!(det.objects[0].label, "cat");
    }
}
