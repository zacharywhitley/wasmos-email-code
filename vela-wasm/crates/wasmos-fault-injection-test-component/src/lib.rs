//! Deliberately-faulty guest component used by the wire-fault
//! integration tests in `wasmos-ui-runtime/tests/wire.rs`.
//!
//! Exposes a single projection — `panic-mid-patch` — with one
//! command, `trigger-panic`. The command:
//!
//!   1. Emits one legitimate `PatchSet` (from-version=0, to-version=1)
//!      via `writer.write(...).await`, so a consumer verifies the
//!      first patch arrives on the wire.
//!   2. Immediately after the await returns, calls `panic!()`. In
//!      wasm the panic lowers to `unreachable`, which surfaces to the
//!      host as a `wasmtime::Trap`. Our session actor treats that as
//!      an unrecoverable `ViewError::Internal`, records
//!      `AuditEvent::PatchStreamFaulted { reason: "internal" }`, and
//!      publishes the fault via `watch<Option<ViewError>>` BEFORE
//!      dropping the patch-side sender — which is the "fault visible
//!      before stream closes" ordering the runtime documents.
//!
//! Deliberately kept out of `wasmos-ui-test-components`: any guest
//! that traps on demand contaminates the counter's stability
//! guarantees. Isolating the fault surface into its own cdylib also
//! keeps its `panic-mid-patch` mount check from clashing with the
//! counter's `projection != "counter"` guard.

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

    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ProviderGuest, GuestViewSession, MountRequest, PatchOperation,
        PatchSet, SetTextOp, Subtree, TextNode, UiCommand, Version, ViewError,
        ViewMetadata, ViewNode, ViewSession as ExportedViewSession, ViewSnapshot,
    };

    struct FaultInjector;

    pub struct FaultSession {
        view_id: String,
        version: Cell<u64>,
        writers: RefCell<Vec<wit_bindgen::StreamWriter<PatchSet>>>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
    }

    impl ProviderGuest for FaultInjector {
        type ViewSession = FaultSession;

        fn list_instances() -> Vec<String> {
            Vec::new()
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "panic-mid-patch" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            let (writer, reader) = wit_stream::new::<PatchSet>();
            Ok(ExportedViewSession::new(FaultSession {
                view_id: "panic-mid-patch-1".to_string(),
                version: Cell::new(0),
                writers: RefCell::new(vec![writer]),
                reader: RefCell::new(Some(reader)),
            }))
        }
    }

    impl GuestViewSession for FaultSession {
        fn metadata(&self) -> ViewMetadata {
            ViewMetadata {
                id: self.view_id.clone(),
                application_instance: "wasmos-fault-injection-test/panic-mid-patch#1"
                    .to_string(),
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
            match cmd.name.as_str() {
                "trigger-panic" => {
                    // Step 1 — emit one legitimate patch. The `.await`
                    // suspends the command body inside wit-bindgen's
                    // task machinery until the host reader consumes it;
                    // the runtime's `PatchConsumer` forwards to the
                    // outbound mpsc, so the wire integration test can
                    // observe it before step 2 fires.
                    let current = self.version.get();
                    let new_version = current + 1;
                    self.version.set(new_version);
                    let patch = PatchSet {
                        view: self.view_id.clone(),
                        from_version: current,
                        to_version: new_version,
                        operations: vec![PatchOperation::SetText(SetTextOp {
                            node: "fault:text".to_string(),
                            value: "before-panic".to_string(),
                        })],
                    };
                    let mut writers = self.writers.borrow_mut().split_off(0);
                    for w in writers.iter_mut() {
                        let _ = w.write(vec![patch.clone()]).await;
                    }
                    self.writers.borrow_mut().extend(writers);
                    // Step 2 — panic on the continuation after the
                    // await. Lowers to `unreachable` in wasm; the host
                    // sees a `wasmtime::Trap` when `store.run_concurrent`
                    // resumes the actor task, and the actor's post-run
                    // cleanup materialises the fault into
                    // `ViewError::Internal` + emits `PatchStreamFaulted`.
                    panic!("fault-injection: intentional trap after first patch");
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

        async fn cancel_command(&self, _idempotency_key: String) -> bool {
            // No in-flight yields to interpose on; there's nothing to
            // cancel. The runtime still resolves the caller's pending
            // future with `Rejected("cancelled")` via its actor-side
            // handling (Wire B semantics).
            false
        }

        fn detach(&self) {
            self.writers.borrow_mut().clear();
        }
    }

    fn build_subtree(text: &str) -> Subtree {
        Subtree {
            root: "fault:root".to_string(),
            nodes: vec![
                ViewNode::Element(ElementNode {
                    id: "fault:root".to_string(),
                    namespace: None,
                    tag: "div".to_string(),
                    attributes: vec![Attribute {
                        name: "class".to_string(),
                        value: "wasmos-fault".to_string(),
                    }],
                    children: vec!["fault:text".to_string()],
                }),
                ViewNode::Text(TextNode {
                    id: "fault:text".to_string(),
                    value: text.to_string(),
                }),
            ],
        }
    }

    export!(FaultInjector);
}
