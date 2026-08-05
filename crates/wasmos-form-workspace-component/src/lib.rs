//! Form-workspace guest component — the Phase 3 Vela-native showcase,
//! now sitting on the D-010 cross-world substrate.
//!
//! One guest, TWO exported worlds' worth of interfaces:
//!
//! * `wasmos:ui/reactive-view` — the browser drives per-keystroke
//!   commands; the capsule broadcasts patches; a snapshot returns the
//!   full form tree.
//! * `wasmos:continuity/freeze-restore` — the browser (or a native
//!   `cross_process_freeze` peer) drives `freeze()` / `restore()` on
//!   the same instance. Bytes are canonical JSON of a
//!   `wasm-continuity::ContinuityEnvelope` — a blake3 integrity
//!   digest, a stable `WorkloadId`, and a `Generation` counter that
//!   advances across restore boundaries.
//!
//! Bridge world: `elena-wasm:worlds-continuity/browser-ui-continuity`.
//! Both `Guest` impls read the same `Rc<RefCell<SharedForm>>` — one
//! canonical state, no shadow copies. See D-010 in
//! `docs/decisions.md` for the invariant.
//!
//! # What changed from the pre-D-010 shape
//!
//! * The hand-rolled JSON envelope (in-line `serialize_envelope` /
//!   `parse_envelope` + `Cursor`) is retired in favour of
//!   `wasmos_vela_substrate::freeze` / `::restore`. The substrate
//!   speaks the real `ContinuityEnvelope` wire format.
//! * The DOM-visible `form-workspace:envelope` element now displays
//!   a short summary (`workload_id` prefix, `generation`, integrity
//!   digest prefix, byte count) rather than the raw envelope JSON —
//!   raw bytes are available via the new WIT `freeze()` export.
//! * The `hydrate` command is retained for backwards compat with the
//!   Playwright spec's boot-time hydrate, but its payload is now
//!   envelope bytes (parsed by the substrate) rather than the
//!   hand-rolled JSON of the previous demo.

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
        Guest as ProviderGuest, GuestViewSession, LeafValue, MountRequest, PatchOperation,
        PatchSet, PayloadField, PropertyValue, SetPropertyOp, SetTextOp, Subtree, TextNode,
        UiCommand, Version, ViewError, ViewMetadata, ViewNode, ViewSession as ExportedViewSession,
        ViewSnapshot,
    };

    use serde::{Deserialize, Serialize};
    use wasmos_vela_substrate::{
        ComponentDigest, ComponentIdentity, ContinuityEnvelope, Generation, Integrity,
        SubstrateError, VelaComponentState, WorkloadId,
    };

    // --- getrandom stub -------------------------------------------------------
    //
    // `wasm-continuity` (via `wasmos-vela-substrate`) pulls `uuid` v4/v7 which
    // links `getrandom 0.3`. The `custom` cfg (see `.cargo/config.toml`) means
    // the linker demands a `__getrandom_v03_custom` symbol; we satisfy it
    // with a zero-fill stub because NO randomness path is reached at runtime
    // (the workload_id is a deterministic byte sequence and the integrity
    // digest is deterministic blake3). Same pattern as
    // `wasm-continuity-example-form-recovery::__getrandom_v03_custom`.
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
        static REGISTRY: RefCell<HashMap<String, Rc<SharedForm>>> =
            RefCell::new(HashMap::new());
        /// The instance the freeze/restore surface acts on. Set on
        /// every `mount()` (last-wins) so the WIT surface has an
        /// instance to freeze — the freeze-restore interface has no
        /// resource handle of its own (unlike reactive-view's
        /// `view-session`), so it needs a well-known target.
        ///
        /// A future substrate revision may promote this to a named
        /// registry keyed by workload_id — the current single-slot
        /// shape matches the form-workspace demo's one-instance-per-
        /// tab default.
        static ACTIVE_FORM: RefCell<Option<Rc<SharedForm>>> =
            RefCell::new(None);
    }

    // ---- IDs ----------------------------------------------------------------
    // Kept as free constants so the node identifiers are grep-able from the
    // Playwright spec and the vite plugin.

    const ROOT_ID: &str = "form-workspace:root";
    const FIELDS_ID: &str = "form-workspace:fields";
    const NAME_INPUT_ID: &str = "form-workspace:field:name";
    const EMAIL_INPUT_ID: &str = "form-workspace:field:email";
    const MESSAGE_INPUT_ID: &str = "form-workspace:field:message";
    const CATEGORY_INPUT_ID: &str = "form-workspace:field:category";
    const SUBSCRIBE_INPUT_ID: &str = "form-workspace:field:subscribe";
    const ENVELOPE_TEXT_ID: &str = "form-workspace:envelope";
    const ENVELOPE_ELEMENT_ID: &str = "form-workspace:envelope-wrap";

    const CATEGORIES: [&str; 3] = ["general", "billing", "support"];

    // ---- Canonical state (D-010 invariant target) ---------------------------
    //
    // `FormState` is what the reactive-view side mutates AND what the
    // freeze/restore side serialises. One `RefCell` per instance. No
    // shadow copies. Any impl that adds a cached-last-frozen-state
    // alongside the live state is a D-010 invariant violation.
    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct FormState {
        // Logical form fields.
        name: String,
        email: String,
        message: String,
        category: String, // one of CATEGORIES; blank means unset.
        subscribe: bool,
        // D-010 substrate identity — travels in every envelope.
        workload_id: WorkloadId,
        generation: Generation,
    }

    impl Default for FormState {
        fn default() -> Self {
            Self {
                name: String::new(),
                email: String::new(),
                message: String::new(),
                category: String::new(),
                subscribe: false,
                // Deterministic bootstrap workload_id — the demo
                // does not need per-instance randomness, and a stable
                // id makes the envelope bytes deterministic. A future
                // real capsule mints one at bootstrap and threads it
                // through the mount request.
                // 16 bytes exactly — the ASCII of "fworkspace0000v1"
                // gives every FormState::default() the same
                // WorkloadId so the demo's envelope bytes are
                // deterministic without needing a randomness source.
                // A future substrate lane threads a per-instance
                // workload_id in via the mount request.
                workload_id: WorkloadId::from_uuid(::uuid::Uuid::from_bytes(
                    *b"fworkspace0000v1",
                )),
                generation: Generation::zero(),
            }
        }
    }

    impl VelaComponentState for FormState {
        fn component_identity() -> ComponentIdentity {
            ComponentIdentity {
                name: "wasmos-form-workspace-component".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"wasmos-form-workspace-component@0.1.0"),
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

    struct SharedForm {
        view_id: String,
        instance_name: String,
        state: RefCell<FormState>,
        version: Cell<u64>,
        detached: Cell<bool>,
        writers: RefCell<Vec<wit_bindgen::StreamWriter<PatchSet>>>,
    }

    pub struct FormSession {
        shared: Rc<SharedForm>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
    }

    impl FormSession {
        fn snapshot_now(&self) -> ViewSnapshot {
            ViewSnapshot {
                view: self.shared.view_id.clone(),
                version: self.shared.version.get(),
                tree: build_full_tree(&self.shared.state.borrow()),
            }
        }
    }

    struct FormWorkspace;

    impl ProviderGuest for FormWorkspace {
        type ViewSession = FormSession;

        fn list_instances() -> Vec<String> {
            REGISTRY.with(|r| r.borrow().keys().cloned().collect())
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "form-workspace" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            let name = request.instance_name.unwrap_or_else(|| {
                format!("anon-{}", NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed))
            });

            let shared = REGISTRY.with(|r| -> Rc<SharedForm> {
                let mut m = r.borrow_mut();
                if let Some(existing) = m.get(&name) {
                    Rc::clone(existing)
                } else {
                    let view_id = format!(
                        "form-workspace-{}",
                        NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)
                    );
                    let fresh = Rc::new(SharedForm {
                        view_id,
                        instance_name: name.clone(),
                        state: RefCell::new(FormState::default()),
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
            ACTIVE_FORM.with(|slot| {
                *slot.borrow_mut() = Some(Rc::clone(&shared));
            });

            Ok(ExportedViewSession::new(FormSession {
                shared,
                reader: RefCell::new(Some(reader)),
            }))
        }
    }

    impl GuestViewSession for FormSession {
        fn metadata(&self) -> ViewMetadata {
            ViewMetadata {
                id: self.shared.view_id.clone(),
                application_instance: format!(
                    "wasmos-form-workspace-component/form-workspace#{}",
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
            // Form commands complete synchronously — no yield window in
            // which a cancel could interpose. Same pattern as the
            // task-list component.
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

            // Ops the command produces (BESIDES the envelope-summary
            // refresh that every command emits).
            let field_ops: Vec<PatchOperation> = match cmd.name.as_str() {
                "set-name" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    self.shared.state.borrow_mut().name = text.clone();
                    vec![property_op(NAME_INPUT_ID, "value", PropertyValue::Text(text))]
                }
                "set-email" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    self.shared.state.borrow_mut().email = text.clone();
                    vec![property_op(EMAIL_INPUT_ID, "value", PropertyValue::Text(text))]
                }
                "set-message" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    self.shared.state.borrow_mut().message = text.clone();
                    vec![property_op(
                        MESSAGE_INPUT_ID,
                        "value",
                        PropertyValue::Text(text),
                    )]
                }
                "set-category" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    if !text.is_empty() && !CATEGORIES.contains(&text.as_str()) {
                        return CommandResult::Rejected(CommandRejectedResult {
                            code: "bad-category".to_string(),
                            message: format!("unknown category '{text}'"),
                        });
                    }
                    self.shared.state.borrow_mut().category = text.clone();
                    vec![property_op(
                        CATEGORY_INPUT_ID,
                        "value",
                        PropertyValue::Text(text),
                    )]
                }
                "set-subscribe" => {
                    let val = payload_boolean(&cmd.payload, "value").unwrap_or(false);
                    self.shared.state.borrow_mut().subscribe = val;
                    vec![property_op(
                        SUBSCRIBE_INPUT_ID,
                        "checked",
                        PropertyValue::Boolean(val),
                    )]
                }
                "hydrate" => {
                    // The hydrate command's payload is a real
                    // ContinuityEnvelope now — the substrate parses it,
                    // verifies integrity, and replaces state in place.
                    // Kept as a UI command (rather than routing solely
                    // through the freeze-restore WIT surface) so the
                    // Playwright spec's boot-time hydrate keeps
                    // working. See D-010's "backwards compat" clause.
                    let bytes = payload_bytes(&cmd.payload, "envelope").unwrap_or_default();
                    let mut state = self.shared.state.borrow_mut();
                    if let Err(err) = wasmos_vela_substrate::restore(&mut *state, &bytes) {
                        let (code, msg) = classify_error(&err);
                        return CommandResult::Rejected(CommandRejectedResult {
                            code,
                            message: msg,
                        });
                    }
                    // Rewrite every field property so the DOM catches
                    // up in one patch batch. Same selectedIndex caveat
                    // as `set-category` — only `.value` for the select.
                    let restored = state.clone();
                    drop(state);
                    vec![
                        property_op(
                            NAME_INPUT_ID,
                            "value",
                            PropertyValue::Text(restored.name),
                        ),
                        property_op(
                            EMAIL_INPUT_ID,
                            "value",
                            PropertyValue::Text(restored.email),
                        ),
                        property_op(
                            MESSAGE_INPUT_ID,
                            "value",
                            PropertyValue::Text(restored.message),
                        ),
                        property_op(
                            CATEGORY_INPUT_ID,
                            "value",
                            PropertyValue::Text(restored.category),
                        ),
                        property_op(
                            SUBSCRIBE_INPUT_ID,
                            "checked",
                            PropertyValue::Boolean(restored.subscribe),
                        ),
                    ]
                }
                other => {
                    return CommandResult::Rejected(CommandRejectedResult {
                        code: "unknown-command".to_string(),
                        message: other.to_string(),
                    });
                }
            };

            // Always follow up with a fresh envelope-summary so the
            // browser has a live "current envelope shape" line to
            // display alongside the form. Raw envelope bytes are
            // available via the WIT freeze() export.
            let mut operations = field_ops;
            let envelope_json = envelope_text_content(&self.shared.state.borrow());
            operations.push(PatchOperation::SetText(SetTextOp {
                node: ENVELOPE_TEXT_ID.to_string(),
                value: envelope_json,
            }));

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
                command_id: format!("fw-{}-{}", self.shared.view_id, new_version),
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
    // canonical state as the reactive-view side (via `ACTIVE_FORM` +
    // `SharedForm::state`) — no shadow copies. That IS the D-010
    // invariant.
    impl FreezeRestoreGuest for FormWorkspace {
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
                // Bump the reactive-view version so the next
                // `snapshot()` reflects the restored fields. A future
                // impl may also broadcast a resynchronize-shaped patch
                // batch on every open session; the current shape
                // matches the browser's boot-time hydrate flow (fetch
                // snapshot after restore).
                shared.version.set(shared.version.get() + 1);
                Ok(())
            })
        }

        fn workload_id() -> String {
            ACTIVE_FORM.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| s.state.borrow().workload_id.to_string())
                    .unwrap_or_default()
            })
        }

        fn generation() -> u64 {
            ACTIVE_FORM.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| s.state.borrow().generation.get())
                    .unwrap_or(0)
            })
        }
    }

    fn with_active<R>(f: impl FnOnce(&SharedForm) -> Result<R, String>) -> Result<R, String> {
        ACTIVE_FORM.with(|slot| {
            let borrow = slot.borrow();
            let shared = borrow
                .as_ref()
                .ok_or_else(|| "no active form-workspace instance — mount one first".to_string())?;
            f(shared.as_ref())
        })
    }

    fn classify_error(err: &SubstrateError) -> (String, String) {
        match err {
            SubstrateError::Serialize(m) => ("envelope-serialize".into(), m.clone()),
            SubstrateError::Decode(m) => ("envelope-parse".into(), m.clone()),
            SubstrateError::Integrity(m) => ("envelope-integrity".into(), m.clone()),
        }
    }

    // ---- payload helpers ----------------------------------------------------

    fn payload_text(payload: &[PayloadField], name: &str) -> Option<String> {
        payload
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| match &f.value {
                LeafValue::Text(s) => Some(s.clone()),
                _ => None,
            })
    }

    fn payload_boolean(payload: &[PayloadField], name: &str) -> Option<bool> {
        payload
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| match &f.value {
                LeafValue::Boolean(v) => Some(*v),
                _ => None,
            })
    }

    fn payload_bytes(payload: &[PayloadField], name: &str) -> Option<Vec<u8>> {
        payload
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| match &f.value {
                LeafValue::Bytes(v) => Some(v.clone()),
                _ => None,
            })
    }

    fn property_op(node: &str, property: &str, value: PropertyValue) -> PatchOperation {
        PatchOperation::SetProperty(SetPropertyOp {
            node: node.to_string(),
            property: property.to_string(),
            value,
        })
    }

    // ---- envelope wire ------------------------------------------------------
    //
    // The DOM text node the browser scrapes on freeze holds the RAW
    // canonical JSON of the ContinuityEnvelope — the same bytes the
    // WIT `freeze()` export returns. Keeping the raw text in the DOM
    // (rather than a summary line) means the browser can freeze
    // without depending on a new SDK surface for the freeze-restore
    // world; a future SDK release that wires that second world can
    // drop the DOM path.
    fn envelope_text_content(state: &FormState) -> String {
        match wasmos_vela_substrate::freeze(state) {
            Ok(bytes) => String::from_utf8(bytes).unwrap_or_else(|_| {
                // The substrate uses canonical JSON, which is always
                // UTF-8 by construction. This branch is
                // defence-in-depth only.
                "envelope: canonical bytes were not UTF-8".to_string()
            }),
            Err(err) => format!("envelope: freeze failed: {err}"),
        }
    }

    /// Compile-time check the digest path stays wired to the
    /// re-exported enum. Kept as a dead-code fn so a future
    /// envelope-shape change surfaces at build time.
    #[allow(dead_code)]
    fn _digest_hex(env: &ContinuityEnvelope) -> String {
        let mut out = String::with_capacity(64);
        match &env.integrity {
            Integrity::Blake3(d) => {
                for b in d {
                    out.push_str(&format!("{b:02x}"));
                }
            }
        }
        out
    }

    // ---- tree builders -----------------------------------------------------

    fn build_full_tree(state: &FormState) -> Subtree {
        let cat_idx = CATEGORIES
            .iter()
            .position(|c| *c == state.category)
            .unwrap_or(0);

        let mut nodes: Vec<ViewNode> = Vec::new();

        let name_input = ViewNode::Element(ElementNode {
            id: NAME_INPUT_ID.to_string(),
            namespace: None,
            tag: "input".to_string(),
            attributes: vec![
                Attribute { name: "type".to_string(), value: "text".to_string() },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "field-name".to_string(),
                },
                Attribute { name: "value".to_string(), value: state.name.clone() },
                Attribute { name: "autocomplete".to_string(), value: "off".to_string() },
            ],
            children: vec![],
        });
        let email_input = ViewNode::Element(ElementNode {
            id: EMAIL_INPUT_ID.to_string(),
            namespace: None,
            tag: "input".to_string(),
            attributes: vec![
                Attribute { name: "type".to_string(), value: "email".to_string() },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "field-email".to_string(),
                },
                Attribute { name: "value".to_string(), value: state.email.clone() },
                Attribute { name: "autocomplete".to_string(), value: "off".to_string() },
            ],
            children: vec![],
        });
        let message_input = ViewNode::Element(ElementNode {
            id: MESSAGE_INPUT_ID.to_string(),
            namespace: None,
            tag: "textarea".to_string(),
            attributes: vec![
                Attribute {
                    name: "data-testid".to_string(),
                    value: "field-message".to_string(),
                },
                Attribute { name: "rows".to_string(), value: "4".to_string() },
            ],
            children: vec![format!("{MESSAGE_INPUT_ID}:text")],
        });
        let message_text = ViewNode::Text(TextNode {
            id: format!("{MESSAGE_INPUT_ID}:text"),
            value: state.message.clone(),
        });

        let mut option_ids: Vec<String> = Vec::new();
        let mut option_nodes: Vec<ViewNode> = Vec::new();
        for (i, cat) in CATEGORIES.iter().enumerate() {
            let opt_id = format!("form-workspace:field:category:option:{cat}");
            let opt_text_id = format!("{opt_id}:text");
            let mut attrs = vec![Attribute {
                name: "value".to_string(),
                value: (*cat).to_string(),
            }];
            if i == cat_idx && !state.category.is_empty() {
                attrs.push(Attribute {
                    name: "selected".to_string(),
                    value: "selected".to_string(),
                });
            }
            option_nodes.push(ViewNode::Element(ElementNode {
                id: opt_id.clone(),
                namespace: None,
                tag: "option".to_string(),
                attributes: attrs,
                children: vec![opt_text_id.clone()],
            }));
            option_nodes.push(ViewNode::Text(TextNode {
                id: opt_text_id,
                value: label_for(cat),
            }));
            option_ids.push(opt_id);
        }
        let select = ViewNode::Element(ElementNode {
            id: CATEGORY_INPUT_ID.to_string(),
            namespace: None,
            tag: "select".to_string(),
            attributes: vec![Attribute {
                name: "data-testid".to_string(),
                value: "field-category".to_string(),
            }],
            children: option_ids,
        });

        let mut subscribe_attrs = vec![
            Attribute { name: "type".to_string(), value: "checkbox".to_string() },
            Attribute {
                name: "data-testid".to_string(),
                value: "field-subscribe".to_string(),
            },
        ];
        if state.subscribe {
            subscribe_attrs.push(Attribute {
                name: "checked".to_string(),
                value: "checked".to_string(),
            });
        }
        let subscribe_input = ViewNode::Element(ElementNode {
            id: SUBSCRIBE_INPUT_ID.to_string(),
            namespace: None,
            tag: "input".to_string(),
            attributes: subscribe_attrs,
            children: vec![],
        });

        let fields = ViewNode::Element(ElementNode {
            id: FIELDS_ID.to_string(),
            namespace: None,
            tag: "div".to_string(),
            attributes: vec![Attribute {
                name: "class".to_string(),
                value: "form-workspace-fields".to_string(),
            }],
            children: vec![
                NAME_INPUT_ID.to_string(),
                EMAIL_INPUT_ID.to_string(),
                MESSAGE_INPUT_ID.to_string(),
                CATEGORY_INPUT_ID.to_string(),
                SUBSCRIBE_INPUT_ID.to_string(),
            ],
        });

        // Envelope-summary element — a `<code>` whose text is the
        // human-readable summary. Raw envelope bytes are available
        // via the WIT freeze() export; the browser side no longer
        // scrapes DOM textContent to get them.
        // The `envelope-json` testid is kept as-is so the browser
        // side (and the Playwright spec) keeps scraping this node to
        // read the on-wire freeze bytes. The bytes are canonical
        // JSON of a `ContinuityEnvelope` now (via
        // wasmos_vela_substrate::freeze) rather than the pre-D-010
        // hand-rolled shape — the testid stays even though the wire
        // format shifted, because it's the semantic role that
        // matters: "the DOM node holding the current envelope
        // bytes".
        let envelope_wrap = ViewNode::Element(ElementNode {
            id: ENVELOPE_ELEMENT_ID.to_string(),
            namespace: None,
            tag: "code".to_string(),
            attributes: vec![
                Attribute {
                    name: "data-testid".to_string(),
                    value: "envelope-json".to_string(),
                },
                Attribute {
                    name: "class".to_string(),
                    value: "form-workspace-envelope".to_string(),
                },
            ],
            children: vec![ENVELOPE_TEXT_ID.to_string()],
        });
        let envelope_text = ViewNode::Text(TextNode {
            id: ENVELOPE_TEXT_ID.to_string(),
            value: envelope_text_content(state),
        });

        let root = ViewNode::Element(ElementNode {
            id: ROOT_ID.to_string(),
            namespace: None,
            tag: "div".to_string(),
            attributes: vec![Attribute {
                name: "class".to_string(),
                value: "form-workspace-root".to_string(),
            }],
            children: vec![FIELDS_ID.to_string(), ENVELOPE_ELEMENT_ID.to_string()],
        });

        nodes.push(root);
        nodes.push(fields);
        nodes.push(name_input);
        nodes.push(email_input);
        nodes.push(message_input);
        nodes.push(message_text);
        nodes.push(select);
        for n in option_nodes {
            nodes.push(n);
        }
        nodes.push(subscribe_input);
        nodes.push(envelope_wrap);
        nodes.push(envelope_text);

        Subtree {
            root: ROOT_ID.to_string(),
            nodes,
        }
    }

    fn label_for(cat: &str) -> String {
        match cat {
            "general" => "General inquiry".to_string(),
            "billing" => "Billing".to_string(),
            "support" => "Product support".to_string(),
            other => other.to_string(),
        }
    }

    export!(FormWorkspace);
}
