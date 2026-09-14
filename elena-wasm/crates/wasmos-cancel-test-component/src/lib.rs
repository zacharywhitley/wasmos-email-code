//! Guest component used by the D-009 partial-cancel browser spec.
//!
//! Exposes one projection — `slow` — with two commands:
//!
//!   - `slow-tick { iterations: integer }` — the yield-point loop.
//!     Each iteration writes one `SetText` PatchSet through the
//!     shared stream writer and `.await`s it. The `.await` is the
//!     yield point the client-side cancel short-circuit needs: while
//!     the guest is parked between iterations, the runtime actor is
//!     free to service other command dispatches (e.g. our own
//!     `cancel-command`) IF wasm-cm's cross-instance-nesting guard
//!     lets them through — which today it does not for the same
//!     instance. D-009 documents both halves: the SDK short-circuit
//!     always fires promptly; the guest MAY continue emitting
//!     patches, and the browser spec asserts their shape rather
//!     than their absence.
//!   - `fast-tick` — one immediate patch, no yield. Used as a
//!     control in the spec: proves the projection wire is alive
//!     without depending on the slow loop's behaviour.
//!
//! Cancel handling is deliberately advisory: `cancel_command` sets a
//! per-key flag which the loop MAY check between iterations. Whether
//! the flag arrives in time is unspecified — the runtime queues
//! `cancel-command` behind the in-flight `slow-tick` per D-009 §1
//! (LiveInstance.callChain + wasm-cm's re-entry guard), so the flag
//! often lands after the loop has already unwound. The SDK
//! short-circuit doesn't rely on the flag; it exists only so a spec
//! that DOES observe an early exit can attribute it correctly.
//!
//! Kept out of `wasmos-ui-test-components` for the same reason
//! `wasmos-fault-injection-test-component` is: bespoke behaviours
//! (a slow loop; a trap) contaminate the counter's stability
//! guarantees, and isolating them into their own cdylibs keeps
//! their projection guards (`projection != "slow"`,
//! `projection != "panic-mid-patch"`) from clashing with each
//! other or with the counter's guard.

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
    use std::collections::HashSet;

    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ProviderGuest, GuestViewSession, LeafValue, MountRequest, PatchOperation,
        PatchSet, PayloadField, SetTextOp, Subtree, TextNode, UiCommand, Version, ViewError,
        ViewMetadata, ViewNode, ViewSession as ExportedViewSession, ViewSnapshot,
    };

    struct CancelTest;

    pub struct SlowSession {
        view_id: String,
        version: Cell<u64>,
        writers: RefCell<Vec<wit_bindgen::StreamWriter<PatchSet>>>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
        /// Idempotency-keys the guest has been asked to cancel. The
        /// slow loop MAY consult this set between iterations. Purely
        /// advisory — the SDK short-circuit doesn't need it and the
        /// browser spec doesn't require it to fire on time.
        cancelled_keys: RefCell<HashSet<String>>,
    }

    impl ProviderGuest for CancelTest {
        type ViewSession = SlowSession;

        fn list_instances() -> Vec<String> {
            Vec::new()
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "slow" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            let (writer, reader) = wit_stream::new::<PatchSet>();
            Ok(ExportedViewSession::new(SlowSession {
                view_id: "cancel-test-1".to_string(),
                version: Cell::new(0),
                writers: RefCell::new(vec![writer]),
                reader: RefCell::new(Some(reader)),
                cancelled_keys: RefCell::new(HashSet::new()),
            }))
        }
    }

    impl SlowSession {
        fn build_patch(&self, text: String) -> PatchSet {
            let current = self.version.get();
            let next = current + 1;
            self.version.set(next);
            PatchSet {
                view: self.view_id.clone(),
                from_version: current,
                to_version: next,
                operations: vec![PatchOperation::SetText(SetTextOp {
                    node: "cancel-test:tick:text".to_string(),
                    value: text,
                })],
            }
        }
    }

    impl GuestViewSession for SlowSession {
        fn metadata(&self) -> ViewMetadata {
            ViewMetadata {
                id: self.view_id.clone(),
                application_instance: "wasmos-cancel-test/slow#1".to_string(),
                version: self.version.get(),
                placement: "browser".to_string(),
            }
        }

        fn snapshot(&self) -> ViewSnapshot {
            ViewSnapshot {
                view: self.view_id.clone(),
                version: self.version.get(),
                tree: build_subtree("initial"),
            }
        }

        fn subscribe_patches(&self) -> wit_bindgen::StreamReader<PatchSet> {
            self.reader.borrow_mut().take().unwrap_or_else(|| {
                let (_, r) = wit_stream::new::<PatchSet>();
                r
            })
        }

        async fn command(&self, cmd: UiCommand) -> CommandResult {
            let key = cmd.idempotency_key.clone();
            match cmd.name.as_str() {
                "slow-tick" => {
                    let iterations = payload_integer(&cmd.payload, "iterations")
                        .unwrap_or(20)
                        .clamp(1, 200) as usize;
                    // Loop, writing one patch per iteration and yielding
                    // at each writer.write.await. See the module doc for
                    // why the yield point matters.
                    for i in 0..iterations {
                        // Advisory cancel check. If the guest DOES see
                        // the flag arrive before the loop finishes it
                        // returns a Rejected("cancelled-by-guest"); the
                        // SDK short-circuit will still have already
                        // resolved the caller with Rejected("cancelled")
                        // (D-009 semantics), so the runtime drops this
                        // return silently through its inflight map.
                        if self.cancelled_keys.borrow().contains(&key) {
                            return CommandResult::Rejected(CommandRejectedResult {
                                code: "cancelled-by-guest".to_string(),
                                message: format!(
                                    "guest observed cancel after {i} iterations"
                                ),
                            });
                        }
                        let patch = self.build_patch(format!("tick-{i}"));
                        let mut writers = self.writers.borrow_mut().split_off(0);
                        for w in writers.iter_mut() {
                            let _ = w.write(vec![patch.clone()]).await;
                        }
                        self.writers.borrow_mut().extend(writers);
                    }
                    CommandResult::Accepted(CommandAcceptedResult {
                        command_id: format!(
                            "slow-tick-{}-{}",
                            self.view_id,
                            self.version.get(),
                        ),
                    })
                }
                "fast-tick" => {
                    // Control command — one patch, no yield. Used by
                    // the browser spec to prove the projection wire is
                    // alive after a cancel (the still-running slow
                    // loop's writes will interleave, so this only
                    // asserts liveness, not exclusivity).
                    let patch = self.build_patch("fast-tick".to_string());
                    let mut writers = self.writers.borrow_mut().split_off(0);
                    for w in writers.iter_mut() {
                        let _ = w.write(vec![patch.clone()]).await;
                    }
                    self.writers.borrow_mut().extend(writers);
                    CommandResult::Accepted(CommandAcceptedResult {
                        command_id: format!(
                            "fast-tick-{}-{}",
                            self.view_id,
                            self.version.get(),
                        ),
                    })
                }
                other => CommandResult::Rejected(CommandRejectedResult {
                    code: "unknown-command".to_string(),
                    message: other.to_string(),
                }),
            }
        }

        fn resynchronize(&self, _since: Version) -> ViewSnapshot {
            self.snapshot()
        }

        async fn cancel_command(&self, idempotency_key: String) -> bool {
            // Record the flag; the loop MAY consult it. Whether the
            // loop notices before it finishes is a wasm-cm scheduling
            // question — see D-009 for why the cross-instance-nesting
            // guard makes this hard to guarantee today.
            self.cancelled_keys.borrow_mut().insert(idempotency_key);
            // Return true when we've done what we can. The runtime's
            // CancelOutcome reports this as `guest_observed: true`
            // even though the loop MAY still be running — the flag
            // was received; whether it fires is a separate question.
            true
        }

        fn detach(&self) {
            self.writers.borrow_mut().clear();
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

    fn build_subtree(text: &str) -> Subtree {
        Subtree {
            root: "cancel-test:root".to_string(),
            nodes: vec![
                ViewNode::Element(ElementNode {
                    id: "cancel-test:root".to_string(),
                    namespace: None,
                    tag: "div".to_string(),
                    attributes: vec![Attribute {
                        name: "class".to_string(),
                        value: "wasmos-cancel-test".to_string(),
                    }],
                    children: vec!["cancel-test:tick".to_string()],
                }),
                ViewNode::Element(ElementNode {
                    id: "cancel-test:tick".to_string(),
                    namespace: None,
                    tag: "span".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "class".to_string(),
                            value: "wasmos-cancel-test__tick".to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: "cancel-test:tick".to_string(),
                        },
                    ],
                    children: vec!["cancel-test:tick:text".to_string()],
                }),
                ViewNode::Text(TextNode {
                    id: "cancel-test:tick:text".to_string(),
                    value: text.to_string(),
                }),
            ],
        }
    }

    export!(CancelTest);
}
