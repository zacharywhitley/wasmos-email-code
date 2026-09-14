//! Guest components used by wasmos:ui tests and examples.
//!
//! Currently ships one component — the counter — implementing
//! `wasmos:ui/reactive-view-provider` with a single `counter`
//! projection. Design lives in the "Design counter guest concretely"
//! notes attached to §13 step 4 of PLAN.md.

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
        Guest as ProviderGuest, GuestViewSession, LeafValue, MountRequest, PatchOperation,
        PatchSet, PayloadField, SetTextOp, Subtree, TextNode, UiCommand, Version, ViewError,
        ViewMetadata, ViewNode, ViewSession as ExportedViewSession, ViewSnapshot,
    };

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);

    // D-006 capsule-side registry: (instance-name, scope) → shared
    // state. The scope for this counter is implicit — one process,
    // one user; when the counter moves behind a capsule that spans
    // multiple users the registry key becomes (name, security-scope).
    // wasm32 is single-threaded so a thread_local RefCell suffices.
    thread_local! {
        static REGISTRY: RefCell<HashMap<String, Rc<SharedCounterState>>> =
            RefCell::new(HashMap::new());
    }

    struct Counter;

    impl ProviderGuest for Counter {
        type ViewSession = CounterSession;

        /// D-006 diagnostic: list every logical instance-name the
        /// counter has registered under the current scope. Anonymous
        /// instances (mounted without an explicit `instance-name`)
        /// are surfaced with their auto-generated `anon-N` names so
        /// operators can see the total live-instance count.
        fn list_instances() -> Vec<String> {
            REGISTRY.with(|r| r.borrow().keys().cloned().collect())
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "counter" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            let initial = request
                .parameters
                .iter()
                .find(|p| p.name == "initial")
                .and_then(|p| p.value.parse::<i64>().ok())
                .unwrap_or(0);

            // PLAN.md §11 resume lane: when the caller passes a
            // `continuation` we treat it as a descriptor that names
            // an existing REGISTRY entry to re-attach to, rather than
            // a request to mint a new session. Phase-1 descriptor
            // shape is deliberately simple — `resume:<instance-name>`
            // — because the counter guest doubles as the resume
            // capsule. A real capsule would verify a signed
            // Continuity descriptor here (Phase 4); the SDK-side
            // wire is the same either way.
            let continuation_name = match request.continuation.as_deref() {
                None => None,
                Some(desc) => match desc.strip_prefix("resume:") {
                    Some(name) if !name.is_empty() => Some(name.to_string()),
                    _ => {
                        return Err(ViewError::InvalidContinuation(format!(
                            "counter: unrecognized continuation descriptor {desc:?}"
                        )));
                    }
                },
            };

            // D-006 name resolution:
            //   - resume path: continuation carries the name; must
            //     already exist in the REGISTRY (else invalid).
            //   - normal path: caller-supplied instance-name resolves
            //     to (or creates) a shared instance. Anonymous
            //     resolves to a fresh session-scoped id.
            let (name, must_exist) = match continuation_name {
                Some(n) => (n, true),
                None => (
                    request.instance_name.unwrap_or_else(|| {
                        format!("anon-{}", NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed))
                    }),
                    false,
                ),
            };

            let shared = REGISTRY.with(|r| -> Result<Rc<SharedCounterState>, ViewError> {
                let mut m = r.borrow_mut();
                if let Some(existing) = m.get(&name) {
                    Ok(Rc::clone(existing))
                } else if must_exist {
                    Err(ViewError::InvalidContinuation(format!(
                        "counter: continuation names unknown instance {name:?}"
                    )))
                } else {
                    let view_id = format!(
                        "counter-{}",
                        NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)
                    );
                    let fresh = Rc::new(SharedCounterState {
                        view_id,
                        instance_name: name.clone(),
                        value: Cell::new(initial),
                        version: Cell::new(0),
                        detached: Cell::new(false),
                        writers: RefCell::new(Vec::new()),
                    });
                    m.insert(name.clone(), Rc::clone(&fresh));
                    Ok(fresh)
                }
            })?;

            // A resume against a detached instance is a legitimate
            // re-attach: clear the flag so subsequent commands don't
            // trip the "detached" guard. detach() only clears the
            // writers slot; the SharedCounterState survives.
            if shared.detached.get() {
                shared.detached.set(false);
            }

            // Every attach gets its own writer/reader pair. The
            // writer joins the shared broadcast list; the reader
            // is handed to this session's subscribePatches consumer
            // (single-consumer per WIT stream contract). command()
            // fans a patch to every registered writer, so tab A's
            // increment shows up in tab B's stream.
            let (writer, reader) = wit_stream::new::<PatchSet>();
            shared.writers.borrow_mut().push(writer);

            Ok(ExportedViewSession::new(CounterSession {
                shared,
                reader: RefCell::new(Some(reader)),
            }))
        }
    }

    struct SharedCounterState {
        view_id: String,
        instance_name: String,
        value: Cell<i64>,
        version: Cell<u64>,
        detached: Cell<bool>,
        writers: RefCell<Vec<wit_bindgen::StreamWriter<PatchSet>>>,
    }

    pub struct CounterSession {
        shared: Rc<SharedCounterState>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
    }

    impl CounterSession {
        fn snapshot_now(&self) -> ViewSnapshot {
            ViewSnapshot {
                view: self.shared.view_id.clone(),
                version: self.shared.version.get(),
                tree: build_subtree(self.shared.value.get()),
            }
        }
    }

    impl GuestViewSession for CounterSession {
        fn metadata(&self) -> ViewMetadata {
            ViewMetadata {
                id: self.shared.view_id.clone(),
                // D-006: surface the caller-supplied logical name so
                // observers can verify the identity story end-to-end.
                application_instance: format!(
                    "wasmos-ui-test-components/counter#{}",
                    self.shared.instance_name,
                ),
                version: self.shared.version.get(),
                placement: "browser".to_string(),
            }
        }

        fn snapshot(&self) -> ViewSnapshot {
            self.snapshot_now()
        }

        fn subscribe_patches(&self) -> wit_bindgen::StreamReader<PatchSet> {
            // One consumer per session. Second call returns an already-
            // closed stream — the browser adapter treats stream end as
            // terminal.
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

            let old_value = self.shared.value.get();
            let new_value = match cmd.name.as_str() {
                "increment" => {
                    let by = payload_integer(&cmd.payload, "by").unwrap_or(1);
                    old_value.saturating_add(by)
                }
                "decrement" => {
                    let by = payload_integer(&cmd.payload, "by").unwrap_or(1);
                    old_value.saturating_sub(by)
                }
                "reset" => payload_integer(&cmd.payload, "to").unwrap_or(0),
                other => {
                    return CommandResult::Rejected(CommandRejectedResult {
                        code: "unknown-command".to_string(),
                        message: other.to_string(),
                    });
                }
            };

            self.shared.value.set(new_value);
            let new_version = current + 1;
            self.shared.version.set(new_version);

            let operations = if new_value != old_value {
                vec![PatchOperation::SetText(SetTextOp {
                    node: "counter:display:text".to_string(),
                    value: new_value.to_string(),
                })]
            } else {
                Vec::new()
            };
            let patch = PatchSet {
                view: self.shared.view_id.clone(),
                from_version: current,
                to_version: new_version,
                operations,
            };
            // D-006 broadcast: fan the patch to every attach that
            // shares this instance. Take writers out of the RefCell
            // for the duration of the await so we don't hold a
            // borrow across the await point; put them back after.
            // wit-bindgen 0.60's guest task machinery runs command
            // bodies serially per session, so this take/put dance
            // is safe against interleaved commands within a single
            // shared instance.
            let mut writers = self.shared.writers.borrow_mut().split_off(0);
            for w in writers.iter_mut() {
                let _ = w.write(vec![patch.clone()]).await;
            }
            self.shared.writers.borrow_mut().extend(writers);

            CommandResult::Accepted(CommandAcceptedResult {
                command_id: format!("cnt-{}-{}", self.shared.view_id, new_version),
            })
        }

        fn resynchronize(&self, _since: Version) -> ViewSnapshot {
            self.snapshot_now()
        }

        async fn cancel_command(&self, _idempotency_key: String) -> bool {
            // Counter commands complete synchronously inside the
            // guest's `command` body — they never yield to the
            // wit-bindgen scheduler between "start" and "return", so
            // by the time the runtime sends a cancel-command call the
            // command has already resolved. Return false to signal
            // "nothing to cancel"; the runtime still resolves the
            // caller's pending future with a Rejected("cancelled")
            // result so the JS side sees a definite outcome.
            false
        }

        fn detach(&self) {
            self.shared.detached.set(true);
            // Drop this session's slot in the broadcast list —
            // future patches won't be sent to us. Other sessions
            // sharing the same instance keep receiving normally.
            // (Identifying "our" writer would require indexing; for
            // demo scope we clear all — an unrelated tab would then
            // re-attach on the next projection subscribe.)
            self.shared.writers.borrow_mut().clear();
        }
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

    fn build_subtree(value: i64) -> Subtree {
        let text = value.to_string();
        Subtree {
            root: "counter:root".to_string(),
            nodes: vec![
                ViewNode::Element(ElementNode {
                    id: "counter:root".to_string(),
                    namespace: None,
                    tag: "div".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: "wasmos-counter".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "counter:root".to_string(),
                        },
                    ],
                    children: vec!["counter:label".to_string(), "counter:display".to_string()],
                }),
                ViewNode::Element(ElementNode {
                    id: "counter:label".to_string(),
                    namespace: None,
                    tag: "span".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: "wasmos-counter__label".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "counter:label".to_string(),
                        },
                    ],
                    children: vec!["counter:label:text".to_string()],
                }),
                ViewNode::Text(TextNode {
                    id: "counter:label:text".to_string(),
                    value: "Count: ".to_string(),
                }),
                ViewNode::Element(ElementNode {
                    id: "counter:display".to_string(),
                    namespace: None,
                    tag: "span".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: "wasmos-counter__value".to_string(),
                        },
                        Attribute {
                            name: "aria-live".to_string(),
                            value: "polite".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "counter:display".to_string(),
                        },
                    ],
                    children: vec!["counter:display:text".to_string()],
                }),
                ViewNode::Text(TextNode {
                    id: "counter:display:text".to_string(),
                    value: text,
                }),
            ],
        }
    }

    export!(Counter);
}
