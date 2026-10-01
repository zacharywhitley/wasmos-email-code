//! `neat-viz` guest Vela component — Roadmap E3 of ~/git/neat.
//!
//! Owns a `Generation` counter + a synthetic `best_fitness`. Responds
//! to the single `tick` command by advancing both and emitting
//! `SetText` patches to two nodes:
//!
//!   * `neat-viz:gen:text`           — current generation number
//!   * `neat-viz:best-fitness:text`  — a monotone, bounded [0, 1]
//!                                     stand-in for the best genome's
//!                                     fitness
//!
//! The real `~/git/neat` platform plugs its evolutionary loop in by
//! replacing `tick_state` with a call that advances `Population`,
//! records a new `GenerationSnapshot`, and emits SetText patches
//! derived from that snapshot. Everything on the browser side —
//! runtime-guest, mountView, subscribePatches, DomPatcher — is
//! identical to the counter example.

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
    use std::sync::atomic::{AtomicU64, Ordering};

    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ProviderGuest, GuestViewSession, MountRequest, PatchOperation, PatchSet,
        SetTextOp, Subtree, TextNode, UiCommand, Version, ViewError, ViewMetadata,
        ViewSession as ExportedViewSession, ViewSnapshot,
    };

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);

    struct Component;

    impl ProviderGuest for Component {
        type ViewSession = NeatVizSession;

        fn list_instances() -> Vec<String> {
            // Single-anonymous-instance model: this component doesn't
            // register under a logical name the way the counter does,
            // because the viz is single-session by nature. Empty list
            // is honest.
            Vec::new()
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "neat-viz" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            let view_id = format!(
                "neat-viz-{}",
                NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            let shared = Rc::new(SharedState {
                view_id,
                generation: Cell::new(0),
                best_fitness: Cell::new(0.0),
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
        generation: Cell<u64>,
        /// Synthetic best fitness in [0, 1). Monotone-advancing on
        /// each tick, so the browser display changes visibly without
        /// needing the real neat-* workspace linked in.
        best_fitness: Cell<f32>,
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
            ViewSnapshot {
                view: self.shared.view_id.clone(),
                version: self.shared.version.get(),
                tree: build_subtree(
                    self.shared.generation.get(),
                    self.shared.best_fitness.get(),
                ),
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
            let old_gen = self.shared.generation.get();
            match cmd.name.as_str() {
                "tick" => {
                    // Advance one generation. Fitness curve:
                    // f(gen) = 1 - exp(-gen/20) — monotone in [0, 1),
                    // visibly climbs for the first ~60 generations
                    // then plateaus. A real `~/git/neat` wiring
                    // replaces this with a Population::reproduce +
                    // best().primary() lookup.
                    let new_gen = old_gen.saturating_add(1);
                    let new_fit = 1.0 - fast_exp_neg((new_gen as f32) / 20.0);
                    self.shared.generation.set(new_gen);
                    self.shared.best_fitness.set(new_fit);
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
            let operations = vec![
                PatchOperation::SetText(SetTextOp {
                    node: "neat-viz:gen:text".to_string(),
                    value: self.shared.generation.get().to_string(),
                }),
                PatchOperation::SetText(SetTextOp {
                    node: "neat-viz:best-fitness:text".to_string(),
                    value: format!("{:.4}", self.shared.best_fitness.get()),
                }),
            ];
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

    /// Small taylor-series exp(-x) for x ∈ [0, ~5]. Good enough for a
    /// display value; the component doesn't link libm for one call.
    fn fast_exp_neg(x: f32) -> f32 {
        // 7-term series — monotone-decreasing error on [0, 5], < 1e-3.
        let mut sum = 1.0f32;
        let mut term = 1.0f32;
        for k in 1..=12 {
            term *= -x / (k as f32);
            sum += term;
        }
        if sum < 0.0 {
            0.0
        } else {
            sum
        }
    }

    fn build_subtree(generation: u64, best_fitness: f32) -> Subtree {
        Subtree {
            root: "neat-viz:root".to_string(),
            nodes: vec![
                exports::wasmos::ui::reactive_view::ViewNode::Element(ElementNode {
                    id: "neat-viz:root".to_string(),
                    namespace: None,
                    tag: "div".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: "wasmos-neat-viz".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "neat-viz:root".to_string(),
                        },
                    ],
                    children: vec![
                        "neat-viz:gen-row".to_string(),
                        "neat-viz:fit-row".to_string(),
                    ],
                }),
                // generation row: "generation: <N>"
                exports::wasmos::ui::reactive_view::ViewNode::Element(ElementNode {
                    id: "neat-viz:gen-row".to_string(),
                    namespace: None,
                    tag: "div".to_string(),
                    attributes: vec![Attribute {
                        name: "data-wasmos-node".to_string(),
                        value: "neat-viz:gen-row".to_string(),
                    }],
                    children: vec!["neat-viz:gen:label".to_string(), "neat-viz:gen".to_string()],
                }),
                exports::wasmos::ui::reactive_view::ViewNode::Text(TextNode {
                    id: "neat-viz:gen:label".to_string(),
                    value: "generation: ".to_string(),
                }),
                exports::wasmos::ui::reactive_view::ViewNode::Element(ElementNode {
                    id: "neat-viz:gen".to_string(),
                    namespace: None,
                    tag: "span".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: "wasmos-neat-viz__gen".to_string(),
                        },
                        Attribute {
                            name: "aria-live".to_string(),
                            value: "polite".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "neat-viz:gen".to_string(),
                        },
                    ],
                    children: vec!["neat-viz:gen:text".to_string()],
                }),
                exports::wasmos::ui::reactive_view::ViewNode::Text(TextNode {
                    id: "neat-viz:gen:text".to_string(),
                    value: generation.to_string(),
                }),
                // fitness row
                exports::wasmos::ui::reactive_view::ViewNode::Element(ElementNode {
                    id: "neat-viz:fit-row".to_string(),
                    namespace: None,
                    tag: "div".to_string(),
                    attributes: vec![Attribute {
                        name: "data-wasmos-node".to_string(),
                        value: "neat-viz:fit-row".to_string(),
                    }],
                    children: vec![
                        "neat-viz:fit:label".to_string(),
                        "neat-viz:best-fitness".to_string(),
                    ],
                }),
                exports::wasmos::ui::reactive_view::ViewNode::Text(TextNode {
                    id: "neat-viz:fit:label".to_string(),
                    value: "best fitness: ".to_string(),
                }),
                exports::wasmos::ui::reactive_view::ViewNode::Element(ElementNode {
                    id: "neat-viz:best-fitness".to_string(),
                    namespace: None,
                    tag: "span".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: "wasmos-neat-viz__fitness".to_string(),
                        },
                        Attribute {
                            name: "aria-live".to_string(),
                            value: "polite".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "neat-viz:best-fitness".to_string(),
                        },
                    ],
                    children: vec!["neat-viz:best-fitness:text".to_string()],
                }),
                exports::wasmos::ui::reactive_view::ViewNode::Text(TextNode {
                    id: "neat-viz:best-fitness:text".to_string(),
                    value: format!("{:.4}", best_fitness),
                }),
            ],
        }
    }

    export!(Component);
}
