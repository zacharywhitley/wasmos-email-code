//! Task-list guest component — the Phase-2 example that exercises
//! D-008's SSR + hydrate round-trip.
//!
//! The guest owns a list of `{ id: u32, text: String, done: bool }`
//! tasks. Commands: `add(text)`, `toggle(id)`, `remove(id)`. The
//! initial subtree is a `<ul>` with one `<li>` per task; toggling
//! moves the classname on the `<li>` and rewrites its display text.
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
        world: "browser-ui",
        path: "../../wit",
        generate_all,
    });

    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ProviderGuest, GuestViewSession, InsertBeforeOp, LeafValue, MountRequest,
        PatchOperation, PatchSet, PayloadField, RemoveNodeOp, SetAttributeOp, Subtree,
        TextNode, UiCommand, Version, ViewError, ViewMetadata, ViewNode,
        ViewSession as ExportedViewSession, ViewSnapshot,
    };

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);

    thread_local! {
        static REGISTRY: RefCell<HashMap<String, Rc<SharedList>>> =
            RefCell::new(HashMap::new());
    }

    struct Task {
        id: u32,
        text: String,
        done: bool,
    }

    struct SharedList {
        view_id: String,
        instance_name: String,
        tasks: RefCell<Vec<Task>>,
        next_id: Cell<u32>,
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
                tree: build_full_tree(&self.shared.tasks.borrow()),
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
                    let mut tasks = Vec::<Task>::new();
                    let mut next_id: u32 = 1;
                    for text in initial {
                        tasks.push(Task {
                            id: next_id,
                            text: text.to_string(),
                            done: false,
                        });
                        next_id += 1;
                    }
                    let fresh = Rc::new(SharedList {
                        view_id,
                        instance_name: name.clone(),
                        tasks: RefCell::new(tasks),
                        next_id: Cell::new(next_id),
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
                    let id = self.shared.next_id.get();
                    self.shared.next_id.set(id + 1);
                    self.shared.tasks.borrow_mut().push(Task {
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
                    let mut tasks = self.shared.tasks.borrow_mut();
                    let Some(t) = tasks.iter_mut().find(|t| t.id == id) else {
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
                    let mut tasks = self.shared.tasks.borrow_mut();
                    let before = tasks.len();
                    tasks.retain(|t| t.id != id);
                    if tasks.len() == before {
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
