//! `neat-viz` Vela guest component — carries over the full
//! `~/git/neat/crates/neat-viz` viz (network SVG + Snake playback +
//! fitness chart) into the Vela surface.
//!
//! Owns a real NEAT Snake population inside the wasm component. On
//! each `tick` command it advances one generation (evaluate →
//! speciate → reproduce), records a one-episode playback of the
//! current-generation best genome, and emits a single `SetText`
//! patch to the `neat-viz:snapshot:text` node carrying a serialized
//! `GenerationSnapshot` JSON.
//!
//! The browser side (examples/neat-viz/src/main.mjs) reads that text
//! node after every patch, parses the JSON, and renders exactly like
//! the existing SSE-driven neat-viz does — same network SVG draw
//! code, same Snake canvas playback, same fitness sparkline.

#![allow(clippy::missing_safety_doc)]

#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "browser-ui",
        path: "../../wit",
        generate_all,
    });

    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ProviderGuest, GuestViewSession, MountRequest, PatchOperation, PatchSet,
        SetTextOp, Subtree, TextNode, UiCommand, Version, ViewError, ViewMetadata, ViewNode,
        ViewSession as ExportedViewSession, ViewSnapshot,
    };

    use neat_core::{DeterministicRng, GenomeId, RngSeed};
    use neat_evolution::{
        evaluate_population, CompatibilityCoefficients, CrossoverConfig, MutationRates,
        Population, PopulationConfig, PopulationStats, SpeciationConfig,
    };
    use neat_exec_scalar::ScalarExecutor;
    use neat_experiments::snake;
    use neat_genome::{build_initial_genome, Genome, InitialTopology, InnovationRegistry, NodeKind};

    use serde::Serialize;

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);
    static CAPSULE_PTR: AtomicPtr<Capsule> = AtomicPtr::new(core::ptr::null_mut());

    const GRID_W: i32 = 10;
    const GRID_H: i32 = 10;
    const MAX_TICKS: u32 = 180;
    const POP_SIZE: usize = 100;
    const SEED: u64 = 1;

    // ---------- state ----------

    struct Capsule {
        rng: DeterministicRng,
        registry: InnovationRegistry,
        population: Population,
        executor: ScalarExecutor,
        best_ever_fitness: f64,
        best_ever_genome: Genome,
        /// Published snapshot JSON (one-way: component → DomPatcher
        /// SetText), updated after every tick.
        snapshot_json: String,
    }

    fn capsule_mut() -> Option<&'static mut Capsule> {
        let p = CAPSULE_PTR.load(Ordering::Acquire);
        if p.is_null() {
            None
        } else {
            Some(unsafe { &mut *p })
        }
    }

    fn init_capsule() {
        let rng = DeterministicRng::from_seed(RngSeed::from_u64(SEED));
        let mut init_rng = rng.split("init");
        let mut registry = InnovationRegistry::new(0);
        let topology = InitialTopology::new(snake::INPUTS, snake::OUTPUTS);
        let mut genomes: Vec<Genome> = Vec::with_capacity(POP_SIZE);
        for i in 0..POP_SIZE {
            let g = build_initial_genome(
                GenomeId::new(i as u64),
                &topology,
                &mut registry,
                || init_rng.gen_range_f32(-1.0, 1.0),
            );
            genomes.push(g);
        }
        let best_ever_genome = genomes[0].clone();
        let population = Population::new(
            genomes,
            PopulationConfig {
                size: POP_SIZE,
                ..Default::default()
            },
            MutationRates::default(),
            CrossoverConfig::default(),
            SpeciationConfig::default(),
            CompatibilityCoefficients::default(),
        );
        let mut c = Box::new(Capsule {
            rng,
            registry,
            population,
            executor: ScalarExecutor::with_default_registry(),
            best_ever_fitness: f64::NEG_INFINITY,
            best_ever_genome,
            snapshot_json: String::new(),
        });
        // Evaluate the initial generation so the first snapshot has
        // real numbers (otherwise stats.best_fitness is -∞ and
        // serde_json emits `null`).
        evaluate_and_cache(&mut c);
        c.snapshot_json = render_snapshot_json(&c);
        let old = CAPSULE_PTR.swap(Box::into_raw(c), Ordering::AcqRel);
        if !old.is_null() {
            drop(unsafe { Box::from_raw(old) });
        }
    }

    fn evaluate_and_cache(c: &mut Capsule) {
        let gen_num = c.population.generation;
        let ep_seeds: Vec<u64> = vec![gen_num.wrapping_mul(1000).wrapping_add(1)];
        let evals = evaluate_population(&c.population.genomes, |g| {
            snake::evaluate(&c.executor, g, (GRID_W, GRID_H), &ep_seeds, MAX_TICKS)
        })
        .expect("evaluate");
        for (id, e) in evals {
            c.population.record_evaluation(id, e);
        }
        c.population.speciate();
        if let Some((g, e)) = c.population.best() {
            if e.primary() > c.best_ever_fitness {
                c.best_ever_fitness = e.primary();
                c.best_ever_genome = g.clone();
            }
        }
    }

    fn render_snapshot_json(c: &Capsule) -> String {
        let stats: PopulationStats = c.population.stats();
        let pop_fitness: Vec<f64> = c
            .population
            .genomes
            .iter()
            .map(|g| {
                c.population
                    .evaluations
                    .get(&g.id)
                    .map(|e| e.primary())
                    .unwrap_or(0.0)
            })
            .collect();
        let (current_best_genome, _) = c
            .population
            .best()
            .map(|(g, _)| (g.clone(), g.id.raw()))
            .unwrap_or_else(|| (c.population.genomes[0].clone(), 0));
        let frames = snake::playback(
            &c.executor,
            &current_best_genome,
            (GRID_W, GRID_H),
            ep_seed(c.population.generation),
            MAX_TICKS,
        )
        .unwrap_or_default();
        let best_score = frames.last().map(|f| f.score).unwrap_or(0);
        let target_fitness =
            ((GRID_W * GRID_H / 2) as f64).powi(2) * 100.0;
        let snapshot = SnapshotJson {
            generation: stats.generation,
            best_fitness: stats.best_fitness,
            mean_fitness: stats.mean_fitness,
            species_count: stats.species_count,
            population_size: c.population.genomes.len(),
            best: best_genome_snapshot(&current_best_genome),
            population_fitness: pop_fitness,
            solved: c.best_ever_fitness >= target_fitness,
            snake: Some(SnakePlaybackJson {
                width: GRID_W,
                height: GRID_H,
                best_score,
                frames: frames
                    .iter()
                    .map(|f| SnakeFrameJson {
                        score: f.score,
                        body: f.body.clone(),
                        food: f.food,
                        alive: f.alive,
                    })
                    .collect(),
            }),
        };
        serde_json::to_string(&snapshot).unwrap_or_default()
    }

    fn ep_seed(gen_num: u64) -> u64 {
        gen_num.wrapping_mul(1000).wrapping_add(1)
    }

    fn best_genome_snapshot(genome: &Genome) -> BestGenomeJson {
        BestGenomeJson {
            id: genome.id.raw(),
            nodes: genome
                .nodes
                .iter()
                .map(|n| NodeJson {
                    id: n.id.raw(),
                    kind: match n.kind {
                        NodeKind::Input => "Input",
                        NodeKind::Output => "Output",
                        NodeKind::Hidden => "Hidden",
                        NodeKind::Bias => "Bias",
                    },
                    bias: n.bias,
                    activation: n.operation.raw(),
                })
                .collect(),
            connections: genome
                .connections
                .iter()
                .map(|c| ConnectionJson {
                    innovation: c.innovation.raw(),
                    source: c.source.raw(),
                    target: c.target.raw(),
                    weight: c.weight,
                    enabled: c.enabled,
                })
                .collect(),
        }
    }

    // ---------- wire schema (JSON) ----------

    #[derive(Serialize)]
    struct SnapshotJson {
        generation: u64,
        best_fitness: f64,
        mean_fitness: f64,
        species_count: usize,
        population_size: usize,
        best: BestGenomeJson,
        population_fitness: Vec<f64>,
        solved: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        snake: Option<SnakePlaybackJson>,
    }
    #[derive(Serialize)]
    struct BestGenomeJson {
        id: u64,
        nodes: Vec<NodeJson>,
        connections: Vec<ConnectionJson>,
    }
    #[derive(Serialize)]
    struct NodeJson {
        id: u32,
        kind: &'static str,
        bias: f32,
        activation: u32,
    }
    #[derive(Serialize)]
    struct ConnectionJson {
        innovation: u32,
        source: u32,
        target: u32,
        weight: f32,
        enabled: bool,
    }
    #[derive(Serialize)]
    struct SnakePlaybackJson {
        width: i32,
        height: i32,
        best_score: u32,
        frames: Vec<SnakeFrameJson>,
    }
    #[derive(Serialize)]
    struct SnakeFrameJson {
        score: u32,
        body: Vec<[i32; 2]>,
        food: [i32; 2],
        alive: bool,
    }

    // ---------- Vela plumbing ----------

    struct Component;

    impl ProviderGuest for Component {
        type ViewSession = NeatVizSession;

        fn list_instances() -> Vec<String> {
            Vec::new()
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "neat-viz" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            if capsule_mut().is_none() {
                init_capsule();
            }
            let view_id = format!(
                "neat-viz-{}",
                NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            let shared = Rc::new(SharedState {
                view_id,
                version: Cell::new(0),
                detached: Cell::new(false),
                writer: RefCell::new(None),
            });
            let (writer, reader) = wit_stream::new::<PatchSet>();
            *shared.writer.borrow_mut() = Some(writer);
            Ok(ExportedViewSession::new(NeatVizSession {
                shared,
                reader: RefCell::new(Some(reader)),
            }))
        }
    }

    struct SharedState {
        view_id: String,
        version: Cell<u64>,
        detached: Cell<bool>,
        writer: RefCell<Option<wit_bindgen::StreamWriter<PatchSet>>>,
    }

    pub struct NeatVizSession {
        shared: Rc<SharedState>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
    }

    impl NeatVizSession {
        fn snapshot_now(&self) -> ViewSnapshot {
            let json = capsule_mut()
                .map(|c| c.snapshot_json.clone())
                .unwrap_or_default();
            ViewSnapshot {
                view: self.shared.view_id.clone(),
                version: self.shared.version.get(),
                tree: build_subtree(&json),
            }
        }
    }

    impl GuestViewSession for NeatVizSession {
        fn metadata(&self) -> ViewMetadata {
            ViewMetadata {
                id: self.shared.view_id.clone(),
                application_instance: "wasmos-neat-viz-component/neat-viz".to_string(),
                version: self.shared.version.get(),
                placement: "browser".to_string(),
            }
        }
        fn snapshot(&self) -> ViewSnapshot {
            self.snapshot_now()
        }
        fn subscribe_patches(&self) -> wit_bindgen::StreamReader<PatchSet> {
            self.reader.borrow_mut().take().unwrap_or_else(|| {
                let (_, r) = wit_stream::new::<PatchSet>();
                r
            })
        }

        async fn command(&self, cmd: UiCommand) -> CommandResult {
            if self.shared.detached.get() {
                return CommandResult::Rejected(CommandRejectedResult {
                    code: "detached".to_string(),
                    message: "session is detached".to_string(),
                });
            }
            let current = self.shared.version.get();
            if let Some(expected) = cmd.expected_version
                && expected != current
            {
                return CommandResult::Conflict(current);
            }
            match cmd.name.as_str() {
                "tick" => {
                    if let Some(c) = capsule_mut() {
                        let gen_num = c.population.generation;
                        let mut reproduce_rng =
                            c.rng.split(&format!("reproduce-{gen_num}"));
                        c.population
                            .reproduce(&mut reproduce_rng, &mut c.registry);
                        evaluate_and_cache(c);
                        c.snapshot_json = render_snapshot_json(c);
                    }
                }
                other => {
                    return CommandResult::Rejected(CommandRejectedResult {
                        code: "unknown-command".to_string(),
                        message: other.to_string(),
                    });
                }
            }
            let new_version = current + 1;
            self.shared.version.set(new_version);
            let json = capsule_mut()
                .map(|c| c.snapshot_json.clone())
                .unwrap_or_default();
            let operations = vec![PatchOperation::SetText(SetTextOp {
                node: "neat-viz:snapshot:text".to_string(),
                value: json,
            })];
            let patch = PatchSet {
                view: self.shared.view_id.clone(),
                from_version: current,
                to_version: new_version,
                operations,
            };
            if let Some(w) = self.shared.writer.borrow_mut().as_mut() {
                let _ = w.write(vec![patch]).await;
            }
            CommandResult::Accepted(CommandAcceptedResult {
                command_id: format!("nv-{}-{}", self.shared.view_id, new_version),
            })
        }

        fn resynchronize(&self, _since: Version) -> ViewSnapshot {
            self.snapshot_now()
        }
        async fn cancel_command(&self, _idempotency_key: String) -> bool {
            false
        }
        fn detach(&self) {
            self.shared.detached.set(true);
            self.shared.writer.borrow_mut().take();
        }
    }

    /// Initial DOM: one hidden <script type="application/json"> text
    /// node that carries the full serialized snapshot. The browser-side
    /// main.mjs intercepts applyPatch, reads this node's text content,
    /// parses as JSON, and renders the actual network SVG + Snake
    /// canvas + fitness chart from the parsed snapshot. Keeps the
    /// patch surface small (one SetText per tick) while reusing all
    /// the existing render code from ~/git/neat/crates/neat-viz.
    fn build_subtree(initial_json: &str) -> Subtree {
        Subtree {
            root: "neat-viz:root".to_string(),
            nodes: vec![
                ViewNode::Element(ElementNode {
                    id: "neat-viz:root".to_string(),
                    namespace: None,
                    tag: "div".to_string(),
                    attributes: vec![Attribute {
                        name: "data-wasmos-node".to_string(),
                        value: "neat-viz:root".to_string(),
                    }],
                    children: vec!["neat-viz:snapshot".to_string()],
                }),
                ViewNode::Element(ElementNode {
                    id: "neat-viz:snapshot".to_string(),
                    namespace: None,
                    tag: "script".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "type".to_string(),
                            value: "application/json".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "neat-viz:snapshot".to_string(),
                        },
                    ],
                    children: vec!["neat-viz:snapshot:text".to_string()],
                }),
                ViewNode::Text(TextNode {
                    id: "neat-viz:snapshot:text".to_string(),
                    value: initial_json.to_string(),
                }),
            ],
        }
    }

    export!(Component);
}
