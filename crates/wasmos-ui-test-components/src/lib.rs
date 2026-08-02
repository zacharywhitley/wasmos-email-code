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
    use std::sync::atomic::{AtomicU64, Ordering};

    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ProviderGuest, GuestViewSession, LeafValue, MountRequest, PatchOperation,
        PatchSet, PayloadField, SetTextOp, Subtree, TextNode, UiCommand, Version, ViewError,
        ViewMetadata, ViewNode, ViewSession as ExportedViewSession, ViewSnapshot,
    };

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);

    struct Counter;

    impl ProviderGuest for Counter {
        type ViewSession = CounterSession;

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
            let view_id = format!(
                "counter-{}",
                NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            let (writer, reader) = wit_stream::new::<PatchSet>();
            Ok(ExportedViewSession::new(CounterSession {
                view_id,
                value: Cell::new(initial),
                version: Cell::new(0),
                detached: Cell::new(false),
                writer: RefCell::new(Some(writer)),
                reader: RefCell::new(Some(reader)),
            }))
        }
    }

    pub struct CounterSession {
        view_id: String,
        value: Cell<i64>,
        version: Cell<u64>,
        detached: Cell<bool>,
        writer: RefCell<Option<wit_bindgen::StreamWriter<PatchSet>>>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
    }

    impl CounterSession {
        fn snapshot_now(&self) -> ViewSnapshot {
            ViewSnapshot {
                view: self.view_id.clone(),
                version: self.version.get(),
                tree: build_subtree(self.value.get()),
            }
        }
    }

    impl GuestViewSession for CounterSession {
        fn metadata(&self) -> ViewMetadata {
            // §15.9 DIAG (session-9 evidence): the counter reports
            // `SELF=0x1` here — i.e. the guest dereferences address 1
            // instead of the Box::into_raw pointer wasm-cm's
            // resource.new stored (0x1101c0 per trace op #14). That
            // proves some lowering path in wasm-cm passes the raw
            // handle=1 to the guest without going through wire_of.
            // Kept as a diagnostic surface; revert to `id: self.view_id.clone()`
            // once the bypass is identified and fixed.
            let self_addr = self as *const CounterSession as usize;
            let view_id_addr = &self.view_id as *const String as usize;
            ViewMetadata {
                id: format!("SELF={:#x}", self_addr),
                application_instance: format!(
                    "VID_ADDR={:#x} VID_LEN={} VID_PTR={:#x}",
                    view_id_addr,
                    self.view_id.len(),
                    self.view_id.as_ptr() as usize,
                ),
                version: self.version.get(),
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
            if self.detached.get() {
                return CommandResult::Rejected(CommandRejectedResult {
                    code: "detached".to_string(),
                    message: "session is detached".to_string(),
                });
            }

            let current = self.version.get();
            if let Some(expected) = cmd.expected_version
                && expected != current
            {
                return CommandResult::Conflict(current);
            }

            let old_value = self.value.get();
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

            self.value.set(new_value);
            let new_version = current + 1;
            self.version.set(new_version);

            let operations = if new_value != old_value {
                vec![PatchOperation::SetText(SetTextOp {
                    node: "counter:display:text".to_string(),
                    value: new_value.to_string(),
                })]
            } else {
                Vec::new()
            };
            let patch = PatchSet {
                view: self.view_id.clone(),
                from_version: current,
                to_version: new_version,
                operations,
            };
            if let Some(w) = self.writer.borrow_mut().as_mut() {
                let _ = w.write(vec![patch]).await;
            }

            CommandResult::Accepted(CommandAcceptedResult {
                command_id: format!("cnt-{}-{}", self.view_id, new_version),
            })
        }

        fn resynchronize(&self, _since: Version) -> ViewSnapshot {
            self.snapshot_now()
        }

        fn detach(&self) {
            self.detached.set(true);
            self.writer.borrow_mut().take();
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
