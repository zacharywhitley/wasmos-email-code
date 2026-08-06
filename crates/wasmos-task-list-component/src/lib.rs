//! Task-list guest component — the Phase-2 example that exercises
//! D-008's SSR + hydrate round-trip, now sitting on the D-010
//! cross-world substrate.
//!
//! One guest, TWO exported worlds' worth of interfaces:
//!
//! * `wasmos:ui/reactive-view` — browser drives `add(text)`,
//!   `toggle(id)`, `remove(id)` per-command; a `<ul>` with one
//!   `<li>` per task is the initial subtree; snapshot() rebuilds the
//!   full tree from `TaskListState.tasks`.
//! * `wasmos:continuity/freeze-restore` — the browser (or a native
//!   `cross_process_freeze` peer) drives `freeze()` / `restore()` on
//!   the same instance. Bytes are canonical JSON of a
//!   `wasm-continuity::ContinuityEnvelope` — a blake3 integrity
//!   digest, a stable `WorkloadId`, and a `Generation` counter that
//!   advances across restore boundaries.
//!
//! Bridge world: `elena-wasm:worlds-continuity/browser-ui-continuity`.
//! Both `Guest` impls read the same `Rc<RefCell<TaskListState>>` —
//! one canonical state, no shadow copies. See D-010 in
//! `docs/decisions.md` for the invariant.
//!
//! The projection is DELIBERATELY constructed so hydrate has real
//! work to do — element data-wnid attributes for every list item,
//! text bracketed inside each item so `SetText` can rewrite the
//! label without re-rendering the whole item.
//!
//! D-006 shared-instance semantics are inherited from the counter's
//! shape: `instance_name` → `(name, scope) → shared state`.

#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "browser-ui-continuity",
        path: "../../wit",
        generate_all,
    });

    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use exports::wasmos::continuity::freeze_restore::Guest as FreezeRestoreGuest;
    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ProviderGuest, GuestViewSession, InsertBeforeOp, LeafValue, MountRequest,
        PatchOperation, PatchSet, PayloadField, RemoveNodeOp, SetAttributeOp, Subtree, TextNode,
        UiCommand, Version, ViewError, ViewMetadata, ViewNode, ViewSession as ExportedViewSession,
        ViewSnapshot,
    };

    use serde::{Deserialize, Serialize};
    use wasmos_vela_substrate::{
        ComponentDigest, ComponentIdentity, Generation, SubstrateError, VelaComponentState,
        WorkloadId,
    };

    // --- getrandom stub -------------------------------------------------------
    //
    // `wasm-continuity` (via `wasmos-vela-substrate`) pulls `uuid` v4/v7 which
    // links `getrandom 0.3`. The `custom` cfg (see `.cargo/config.toml`) means
    // the linker demands a `__getrandom_v03_custom` symbol; we satisfy it
    // with a zero-fill stub because NO randomness path is reached at runtime
    // (the workload_id is a deterministic byte sequence and the integrity
    // digest is deterministic blake3). Same pattern as
    // `wasmos-form-workspace-component::__getrandom_v03_custom`.
    #[unsafe(no_mangle)]
    unsafe extern "Rust" fn __getrandom_v03_custom(
        dest: *mut u8,
        len: usize,
    ) -> Result<(), ::getrandom::Error> {
        // SAFETY: getrandom's contract states `dest` points to at least
        // `len` writable bytes.
        unsafe {
            ::core::ptr::write_bytes(dest, 0, len);
        }
        Ok(())
    }

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);

    thread_local! {
        static REGISTRY: RefCell<HashMap<String, Rc<SharedList>>> =
            RefCell::new(HashMap::new());
        /// The instance the freeze/restore surface acts on. Set on
        /// every `mount()` (last-wins) so the WIT surface has an
        /// instance to freeze — the freeze-restore interface has no
        /// resource handle of its own (unlike reactive-view's
        /// `view-session`), so it needs a well-known target. Mirrors
        /// the form-workspace `ACTIVE_FORM` shape.
        static ACTIVE_LIST: RefCell<Option<Rc<SharedList>>> =
            RefCell::new(None);
    }

    // ---- Canonical state (D-010 invariant target) ---------------------------
    //
    // `TaskListState` is what the reactive-view side mutates AND what
    // the freeze/restore side serialises. One `RefCell` per instance.
    // No shadow copies. Any impl that adds a cached-last-frozen-state
    // alongside the live state is a D-010 invariant violation.
    //
    // The session-only fields (view_id, instance_name, version,
    // detached, writers) live on `SharedList`, NOT on this struct:
    // they are reactive-view session metadata (per-mount) rather than
    // durable workload state, so they don't ride the continuity
    // envelope. `version` in particular is a reactive-view protocol
    // counter — a restored instance keeps its session-side version
    // and simply bumps it once so subscribers know to resynchronize.
    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct TaskListState {
        tasks: Vec<Task>,
        next_id: u32,
        // D-010 substrate identity — travels in every envelope.
        workload_id: WorkloadId,
        generation: Generation,
    }

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
    struct Task {
        id: u32,
        text: String,
        done: bool,
    }

    impl TaskListState {
        fn bootstrap(initial: &[&str]) -> Self {
            let mut tasks = Vec::<Task>::with_capacity(initial.len());
            let mut next_id: u32 = 1;
            for text in initial {
                tasks.push(Task {
                    id: next_id,
                    text: (*text).to_string(),
                    done: false,
                });
                next_id += 1;
            }
            Self {
                tasks,
                next_id,
                // Deterministic bootstrap workload_id — the demo does
                // not need per-instance randomness, and a stable id
                // makes the envelope bytes deterministic. 16 bytes
                // exactly — the ASCII of "tasklist00000v01" gives
                // every TaskListState::bootstrap() the same
                // WorkloadId so the demo's envelope bytes are
                // deterministic without needing a randomness source.
                // Mirrors form-workspace's deterministic bootstrap.
                workload_id: WorkloadId::from_uuid(::uuid::Uuid::from_bytes(
                    *b"tasklist00000v01",
                )),
                generation: Generation::zero(),
            }
        }
    }

    impl VelaComponentState for TaskListState {
        fn component_identity() -> ComponentIdentity {
            ComponentIdentity {
                name: "wasmos-task-list-component".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"wasmos-task-list-component@0.1.0"),
            }
        }
        fn workload_id(&self) -> WorkloadId {
            self.workload_id
        }
        fn set_workload_id(&mut self, id: WorkloadId) {
            self.workload_id = id;
        }
        fn generation(&self) -> Generation {
            self.generation
        }
        fn set_generation(&mut self, generation: Generation) {
            self.generation = generation;
        }
    }

    struct SharedList {
        view_id: String,
        instance_name: String,
        state: RefCell<TaskListState>,
        version: Cell<u64>,
        detached: Cell<bool>,
        writers: RefCell<Vec<wit_bindgen::StreamWriter<PatchSet>>>,
    }

    pub struct ListSession {
        shared: Rc<SharedList>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
    }

    impl ListSession {
        fn snapshot_now(&self) -> ViewSnapshot {
            ViewSnapshot {
                view: self.shared.view_id.clone(),
                version: self.shared.version.get(),
                tree: build_full_tree(&self.shared.state.borrow().tasks),
            }
        }
    }

    struct TaskList;

    impl ProviderGuest for TaskList {
        type ViewSession = ListSession;

        fn list_instances() -> Vec<String> {
            REGISTRY.with(|r| r.borrow().keys().cloned().collect())
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "task-list" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            // `initial` is a comma-separated list; e.g. "buy-milk,write-blog"
            let initial: Vec<&str> = request
                .parameters
                .iter()
                .find(|p| p.name == "initial")
                .map(|p| p.value.as_str())
                .unwrap_or("")
                .split(',')
                .filter(|s| !s.is_empty())
                .collect();

            let name = request.instance_name.unwrap_or_else(|| {
                format!("anon-{}", NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed))
            });

            let shared = REGISTRY.with(|r| -> Rc<SharedList> {
                let mut m = r.borrow_mut();
                if let Some(existing) = m.get(&name) {
                    Rc::clone(existing)
                } else {
                    let view_id = format!(
                        "task-list-{}",
                        NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)
                    );
                    let fresh = Rc::new(SharedList {
                        view_id,
                        instance_name: name.clone(),
                        state: RefCell::new(TaskListState::bootstrap(&initial)),
                        version: Cell::new(0),
                        detached: Cell::new(false),
                        writers: RefCell::new(Vec::new()),
                    });
                    m.insert(name.clone(), Rc::clone(&fresh));
                    fresh
                }
            });

            if shared.detached.get() {
                shared.detached.set(false);
            }
            let (writer, reader) = wit_stream::new::<PatchSet>();
            shared.writers.borrow_mut().push(writer);

            // Point the freeze-restore surface at this instance.
            // Last-wins so the newest mount is what freeze() acts on.
            ACTIVE_LIST.with(|slot| {
                *slot.borrow_mut() = Some(Rc::clone(&shared));
            });

            Ok(ExportedViewSession::new(ListSession {
                shared,
                reader: RefCell::new(Some(reader)),
            }))
        }
    }

    impl GuestViewSession for ListSession {
        fn metadata(&self) -> ViewMetadata {
            ViewMetadata {
                id: self.shared.view_id.clone(),
                application_instance: format!(
                    "wasmos-task-list-component/task-list#{}",
                    self.shared.instance_name,
                ),
                version: self.shared.version.get(),
                placement: "browser".to_string(),
            }
        }

        fn snapshot(&self) -> ViewSnapshot {
            self.snapshot_now()
        }

        async fn cancel_command(&self, _idempotency_key: String) -> bool {
            // Task-list commands complete synchronously — no yield
            // window in which a cancel could interpose. Return false;
            // the runtime still resolves the pending future with
            // Rejected("cancelled") on the caller side (Wire B).
            false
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

            let operations: Vec<PatchOperation> = match cmd.name.as_str() {
                "add" => {
                    let text = payload_text(&cmd.payload, "text").unwrap_or_default();
                    if text.is_empty() {
                        return CommandResult::Rejected(CommandRejectedResult {
                            code: "missing-text".to_string(),
                            message: "add requires payload.text".to_string(),
                        });
                    }
                    let mut state = self.shared.state.borrow_mut();
                    let id = state.next_id;
                    state.next_id += 1;
                    state.tasks.push(Task {
                        id,
                        text: text.clone(),
                        done: false,
                    });
                    vec![PatchOperation::InsertBefore(InsertBeforeOp {
                        parent: "task-list:list".to_string(),
                        insert: build_item_subtree(&Task {
                            id,
                            text,
                            done: false,
                        }),
                        before: None,
                    })]
                }
                "toggle" => {
                    let id = match payload_integer(&cmd.payload, "id") {
                        Some(v) if v > 0 && v <= u32::MAX as i64 => v as u32,
                        _ => {
                            return CommandResult::Rejected(CommandRejectedResult {
                                code: "bad-id".to_string(),
                                message: "toggle requires numeric payload.id".to_string(),
                            });
                        }
                    };
                    let mut state = self.shared.state.borrow_mut();
                    let Some(t) = state.tasks.iter_mut().find(|t| t.id == id) else {
                        return CommandResult::Rejected(CommandRejectedResult {
                            code: "not-found".to_string(),
                            message: format!("no task with id {id}"),
                        });
                    };
                    t.done = !t.done;
                    let attr_val = if t.done { "task done" } else { "task" };
                    vec![PatchOperation::SetAttribute(SetAttributeOp {
                        node: item_id(id),
                        attribute: "class".to_string(),
                        value: attr_val.to_string(),
                    })]
                }
                "remove" => {
                    let id = match payload_integer(&cmd.payload, "id") {
                        Some(v) if v > 0 && v <= u32::MAX as i64 => v as u32,
                        _ => {
                            return CommandResult::Rejected(CommandRejectedResult {
                                code: "bad-id".to_string(),
                                message: "remove requires numeric payload.id".to_string(),
                            });
                        }
                    };
                    let mut state = self.shared.state.borrow_mut();
                    let before = state.tasks.len();
                    state.tasks.retain(|t| t.id != id);
                    if state.tasks.len() == before {
                        return CommandResult::Rejected(CommandRejectedResult {
                            code: "not-found".to_string(),
                            message: format!("no task with id {id}"),
                        });
                    }
                    vec![PatchOperation::RemoveNode(RemoveNodeOp {
                        node: item_id(id),
                    })]
                }
                other => {
                    return CommandResult::Rejected(CommandRejectedResult {
                        code: "unknown-command".to_string(),
                        message: other.to_string(),
                    });
                }
            };

            let new_version = current + 1;
            self.shared.version.set(new_version);
            let patch = PatchSet {
                view: self.shared.view_id.clone(),
                from_version: current,
                to_version: new_version,
                operations,
            };
            let mut writers = self.shared.writers.borrow_mut().split_off(0);
            for w in writers.iter_mut() {
                let _ = w.write(vec![patch.clone()]).await;
            }
            self.shared.writers.borrow_mut().extend(writers);
            CommandResult::Accepted(CommandAcceptedResult {
                command_id: format!("tl-{}-{}", self.shared.view_id, new_version),
            })
        }

        fn resynchronize(&self, _since: Version) -> ViewSnapshot {
            self.snapshot_now()
        }

        fn detach(&self) {
            self.shared.detached.set(true);
            self.shared.writers.borrow_mut().clear();
        }
    }

    // ---- freeze-restore world impl ------------------------------------------
    //
    // The second exported world's Guest impl. Reads / writes the same
    // canonical state as the reactive-view side (via `ACTIVE_LIST` +
    // `SharedList::state`) — no shadow copies. That IS the D-010
    // invariant.
    impl FreezeRestoreGuest for TaskList {
        fn freeze() -> Result<Vec<u8>, String> {
            with_active(|shared| {
                wasmos_vela_substrate::freeze(&*shared.state.borrow())
                    .map_err(|e| format!("freeze: {e}"))
            })
        }

        fn restore(envelope: Vec<u8>) -> Result<(), String> {
            with_active(|shared| {
                let mut state = shared.state.borrow_mut();
                wasmos_vela_substrate::restore(&mut *state, &envelope)
                    .map_err(|e| format!("restore: {e}"))?;
                // Bump the reactive-view version so subscribers know
                // to resynchronize. Same pattern as form-workspace.
                shared.version.set(shared.version.get() + 1);
                Ok(())
            })
        }

        fn workload_id() -> String {
            ACTIVE_LIST.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| s.state.borrow().workload_id.to_string())
                    .unwrap_or_default()
            })
        }

        fn generation() -> u64 {
            ACTIVE_LIST.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| s.state.borrow().generation.get())
                    .unwrap_or(0)
            })
        }
    }

    fn with_active<R>(f: impl FnOnce(&SharedList) -> Result<R, String>) -> Result<R, String> {
        ACTIVE_LIST.with(|slot| {
            let borrow = slot.borrow();
            let shared = borrow
                .as_ref()
                .ok_or_else(|| "no active task-list instance — mount one first".to_string())?;
            f(shared.as_ref())
        })
    }

    /// Referenced from tests via `SubstrateError`-shaped classification.
    /// Kept as dead code because the reactive-view surface does not
    /// tunnel envelope-bytes through a UI command today (unlike
    /// form-workspace's `hydrate` command) — restore travels only via
    /// the WIT freeze-restore export. Guarantees the classification
    /// stays wired if a future command grows a `hydrate` variant.
    #[allow(dead_code)]
    fn classify_error(err: &SubstrateError) -> (String, String) {
        match err {
            SubstrateError::Serialize(m) => ("envelope-serialize".into(), m.clone()),
            SubstrateError::Decode(m) => ("envelope-parse".into(), m.clone()),
            SubstrateError::Integrity(m) => ("envelope-integrity".into(), m.clone()),
        }
    }

    fn payload_text(payload: &[PayloadField], name: &str) -> Option<String> {
        payload
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| match &f.value {
                LeafValue::Text(s) => Some(s.clone()),
                _ => None,
            })
    }

    fn payload_integer(payload: &[PayloadField], name: &str) -> Option<i64> {
        payload
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| match &f.value {
                LeafValue::Integer(v) => Some(*v),
                _ => None,
            })
    }

    fn item_id(id: u32) -> String {
        format!("task-list:item:{id}")
    }
    fn item_text_id(id: u32) -> String {
        format!("task-list:item:{id}:text")
    }

    fn build_item_subtree(t: &Task) -> Subtree {
        let li_id = item_id(t.id);
        let tx_id = item_text_id(t.id);
        Subtree {
            root: li_id.clone(),
            nodes: vec![
                ViewNode::Element(ElementNode {
                    id: li_id.clone(),
                    namespace: None,
                    tag: "li".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: if t.done { "task done" } else { "task" }.to_string(),
                        },
                        Attribute {
                            name: "data-task-id".to_string(),
                            value: t.id.to_string(),
                        },
                    ],
                    children: vec![tx_id.clone()],
                }),
                ViewNode::Text(TextNode {
                    id: tx_id,
                    value: t.text.clone(),
                }),
            ],
        }
    }

    fn build_full_tree(tasks: &[Task]) -> Subtree {
        let list_id = "task-list:list".to_string();
        let root_id = "task-list:root".to_string();
        let mut nodes: Vec<ViewNode> = Vec::with_capacity(1 + tasks.len() * 2);
        let mut list_children: Vec<String> = Vec::with_capacity(tasks.len());
        for t in tasks {
            let sub = build_item_subtree(t);
            list_children.push(sub.root.clone());
            for n in sub.nodes {
                nodes.push(n);
            }
        }
        nodes.insert(
            0,
            ViewNode::Element(ElementNode {
                id: list_id.clone(),
                namespace: None,
                tag: "ul".to_string(),
                attributes: vec![Attribute {
                    name: "class".to_string(),
                    value: "task-list".to_string(),
                }],
                children: list_children,
            }),
        );
        nodes.insert(
            0,
            ViewNode::Element(ElementNode {
                id: root_id.clone(),
                namespace: None,
                tag: "div".to_string(),
                attributes: vec![Attribute {
                    name: "class".to_string(),
                    value: "task-list-widget".to_string(),
                }],
                children: vec![list_id],
            }),
        );
        Subtree {
            root: root_id,
            nodes,
        }
    }

    export!(TaskList);
}
