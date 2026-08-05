//! Form-workspace guest component — the Phase 3 Vela-native showcase.
//!
//! The capsule owns every field of a small form (name, email, message,
//! category, subscribe). The browser sends one command per keystroke —
//! it does NOT shadow the state locally. On mount, the capsule replays
//! its current state into the view as `SetProperty` patches so the
//! form fields reflect what the capsule remembers, and on every command
//! it emits both:
//!
//!   1. A `SetText` on the `form-workspace:envelope` node whose content
//!      is a canonical JSON snapshot of the whole form. This is the
//!      "envelope" the browser hands to IndexedDB on freeze.
//!   2. A `SetProperty` on the field that changed (so if the same view
//!      is open in a second tab and a command lands there, that tab
//!      also updates — the shared-instance semantics from D-006).
//!
//! `hydrate` is a special command whose payload carries an `envelope`
//! `bytes` field. The capsule parses it (tiny hand-rolled JSON reader —
//! no serde in a `wit-bindgen` component we haven't opted into), swaps
//! its state, and emits a fresh envelope + a SetProperty patch for
//! every field. The resulting version bump feeds the same patch stream
//! the browser is already subscribed to — no separate "restore" wire.
//!
//! # Corner cuts
//!
//! Documented in `examples/form-workspace/README.md`. The one that
//! matters most: the envelope is plain JSON, not a wasm-continuity
//! `ContinuityEnvelope` — no fence, no integrity digest, no substrate.
//! The wasm-continuity form-recovery workload targets its own
//! `workload` world (see `wasm-continuity/crates/wasm-continuity-example-form-recovery/wit/form-recovery.wit`),
//! not the Vela `browser-ui` world; composing them in one component is
//! future work. This showcase illustrates the SHAPE of the
//! resume-vs-reconstruct story on top of the existing Vela plumbing.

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
        PatchSet, PayloadField, PropertyValue, SetPropertyOp, SetTextOp, Subtree, TextNode,
        UiCommand, Version, ViewError, ViewMetadata, ViewNode, ViewSession as ExportedViewSession,
        ViewSnapshot,
    };

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);

    thread_local! {
        static REGISTRY: RefCell<HashMap<String, Rc<SharedForm>>> =
            RefCell::new(HashMap::new());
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

    #[derive(Clone, Default)]
    struct FormState {
        name: String,
        email: String,
        message: String,
        category: String, // one of CATEGORIES; blank means unset.
        subscribe: bool,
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

            // Ops the command produces (BESIDES the envelope refresh
            // that every command emits). `None` means the command was
            // rejected up here.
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
                    let idx = CATEGORIES.iter().position(|c| *c == text).unwrap_or(0) as i64;
                    vec![
                        property_op(
                            CATEGORY_INPUT_ID,
                            "selectedIndex",
                            PropertyValue::Integer(idx),
                        ),
                        property_op(CATEGORY_INPUT_ID, "value", PropertyValue::Text(text)),
                    ]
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
                    let bytes = payload_bytes(&cmd.payload, "envelope").unwrap_or_default();
                    let text = match std::str::from_utf8(&bytes) {
                        Ok(s) => s.to_string(),
                        Err(err) => {
                            return CommandResult::Rejected(CommandRejectedResult {
                                code: "envelope-utf8".to_string(),
                                message: format!("envelope is not valid UTF-8: {err}"),
                            });
                        }
                    };
                    let restored = match parse_envelope(&text) {
                        Ok(s) => s,
                        Err(err) => {
                            return CommandResult::Rejected(CommandRejectedResult {
                                code: "envelope-parse".to_string(),
                                message: err,
                            });
                        }
                    };
                    *self.shared.state.borrow_mut() = restored.clone();
                    // Rewrite every field property so the DOM catches
                    // up in one patch batch.
                    let cat_idx = CATEGORIES
                        .iter()
                        .position(|c| *c == restored.category)
                        .unwrap_or(0) as i64;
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
                            "selectedIndex",
                            PropertyValue::Integer(cat_idx),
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

            // Always follow up with a fresh envelope so the browser can
            // freeze at any time by reading the envelope element's
            // textContent.
            let mut operations = field_ops;
            operations.push(PatchOperation::SetText(SetTextOp {
                node: ENVELOPE_TEXT_ID.to_string(),
                value: serialize_envelope(&self.shared.state.borrow()),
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

    // ---- envelope encode/decode --------------------------------------------
    //
    // A tiny hand-rolled JSON writer/reader. serde would drag a large
    // dep-graph into a component we haven't opted into for a payload
    // this small; the reader is intentionally forgiving (only recognises
    // the exact key set the writer emits).

    fn serialize_envelope(state: &FormState) -> String {
        let mut out = String::new();
        out.push('{');
        out.push_str("\"v\":1,");
        push_json_string_pair(&mut out, "name", &state.name);
        out.push(',');
        push_json_string_pair(&mut out, "email", &state.email);
        out.push(',');
        push_json_string_pair(&mut out, "message", &state.message);
        out.push(',');
        push_json_string_pair(&mut out, "category", &state.category);
        out.push(',');
        out.push_str("\"subscribe\":");
        out.push_str(if state.subscribe { "true" } else { "false" });
        out.push('}');
        out
    }

    fn push_json_string_pair(out: &mut String, key: &str, value: &str) {
        out.push('"');
        out.push_str(key);
        out.push_str("\":");
        push_json_string(out, value);
    }

    fn push_json_string(out: &mut String, s: &str) {
        out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }

    /// Bare-minimum JSON reader for the object shape `serialize_envelope`
    /// emits. Not a general JSON parser: whitespace-tolerant, but keys
    /// unknown to the reader are quietly skipped.
    fn parse_envelope(text: &str) -> Result<FormState, String> {
        let bytes = text.as_bytes();
        let mut cursor = Cursor::new(bytes);
        cursor.skip_ws();
        cursor
            .expect(b'{')
            .map_err(|_| "envelope: expected '{' at start".to_string())?;
        let mut state = FormState::default();
        loop {
            cursor.skip_ws();
            if cursor.peek() == Some(b'}') {
                cursor.bump();
                break;
            }
            let key = cursor.parse_string().map_err(|e| format!("key: {e}"))?;
            cursor.skip_ws();
            cursor
                .expect(b':')
                .map_err(|_| "envelope: expected ':'".to_string())?;
            cursor.skip_ws();
            match key.as_str() {
                "name" => state.name = cursor.parse_string().map_err(|e| format!("name: {e}"))?,
                "email" => state.email = cursor.parse_string().map_err(|e| format!("email: {e}"))?,
                "message" => {
                    state.message = cursor.parse_string().map_err(|e| format!("message: {e}"))?
                }
                "category" => {
                    state.category = cursor
                        .parse_string()
                        .map_err(|e| format!("category: {e}"))?
                }
                "subscribe" => {
                    state.subscribe = cursor
                        .parse_bool()
                        .map_err(|e| format!("subscribe: {e}"))?
                }
                _ => {
                    // Skip an unrecognised value — v, plus anything a
                    // future writer might add.
                    cursor.skip_value()?;
                }
            }
            cursor.skip_ws();
            match cursor.peek() {
                Some(b',') => {
                    cursor.bump();
                }
                Some(b'}') => {
                    cursor.bump();
                    break;
                }
                _ => return Err("envelope: expected ',' or '}'".to_string()),
            }
        }
        if !state.category.is_empty() && !CATEGORIES.contains(&state.category.as_str()) {
            return Err(format!("unknown category '{}'", state.category));
        }
        Ok(state)
    }

    struct Cursor<'a> {
        buf: &'a [u8],
        pos: usize,
    }

    impl<'a> Cursor<'a> {
        fn new(buf: &'a [u8]) -> Self {
            Self { buf, pos: 0 }
        }
        fn peek(&self) -> Option<u8> {
            self.buf.get(self.pos).copied()
        }
        fn bump(&mut self) {
            self.pos += 1;
        }
        fn skip_ws(&mut self) {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                self.bump();
            }
        }
        fn expect(&mut self, byte: u8) -> Result<(), ()> {
            if self.peek() == Some(byte) {
                self.bump();
                Ok(())
            } else {
                Err(())
            }
        }
        fn parse_string(&mut self) -> Result<String, String> {
            self.expect(b'"').map_err(|_| "expected '\"'".to_string())?;
            let mut out = String::new();
            loop {
                match self.peek() {
                    Some(b'"') => {
                        self.bump();
                        return Ok(out);
                    }
                    Some(b'\\') => {
                        self.bump();
                        match self.peek() {
                            Some(b'"') => {
                                out.push('"');
                                self.bump();
                            }
                            Some(b'\\') => {
                                out.push('\\');
                                self.bump();
                            }
                            Some(b'/') => {
                                out.push('/');
                                self.bump();
                            }
                            Some(b'n') => {
                                out.push('\n');
                                self.bump();
                            }
                            Some(b'r') => {
                                out.push('\r');
                                self.bump();
                            }
                            Some(b't') => {
                                out.push('\t');
                                self.bump();
                            }
                            Some(b'u') => {
                                self.bump();
                                let mut code: u32 = 0;
                                for _ in 0..4 {
                                    let b = self
                                        .peek()
                                        .ok_or("unterminated \\u escape".to_string())?;
                                    self.bump();
                                    let d = match b {
                                        b'0'..=b'9' => b - b'0',
                                        b'a'..=b'f' => b - b'a' + 10,
                                        b'A'..=b'F' => b - b'A' + 10,
                                        _ => {
                                            return Err(format!(
                                                "invalid hex in \\u escape: {}",
                                                b as char
                                            ));
                                        }
                                    };
                                    code = (code << 4) | (d as u32);
                                }
                                if let Some(c) = char::from_u32(code) {
                                    out.push(c);
                                } else {
                                    return Err(format!("invalid unicode escape: {code:#x}"));
                                }
                            }
                            Some(other) => {
                                return Err(format!("unknown escape \\{}", other as char));
                            }
                            None => return Err("unterminated string".to_string()),
                        }
                    }
                    Some(b) => {
                        // Multi-byte UTF-8 walk: gather bytes until the
                        // next non-continuation, then interpret.
                        if b < 0x80 {
                            out.push(b as char);
                            self.bump();
                        } else {
                            let start = self.pos;
                            self.bump();
                            while matches!(self.peek(), Some(c) if (c & 0b1100_0000) == 0b1000_0000)
                            {
                                self.bump();
                            }
                            let slice = &self.buf[start..self.pos];
                            match std::str::from_utf8(slice) {
                                Ok(s) => out.push_str(s),
                                Err(_) => return Err("invalid UTF-8 in string".to_string()),
                            }
                        }
                    }
                    None => return Err("unterminated string".to_string()),
                }
            }
        }
        fn parse_bool(&mut self) -> Result<bool, String> {
            if self.buf[self.pos..].starts_with(b"true") {
                self.pos += 4;
                Ok(true)
            } else if self.buf[self.pos..].starts_with(b"false") {
                self.pos += 5;
                Ok(false)
            } else {
                Err("expected boolean".to_string())
            }
        }
        fn skip_value(&mut self) -> Result<(), String> {
            self.skip_ws();
            match self.peek() {
                Some(b'"') => {
                    let _ = self.parse_string()?;
                    Ok(())
                }
                Some(b't') | Some(b'f') => {
                    let _ = self.parse_bool()?;
                    Ok(())
                }
                Some(b'n') => {
                    if self.buf[self.pos..].starts_with(b"null") {
                        self.pos += 4;
                        Ok(())
                    } else {
                        Err("expected null".to_string())
                    }
                }
                Some(b) if b == b'-' || b.is_ascii_digit() => {
                    while matches!(self.peek(), Some(c) if c == b'-' || c == b'+' || c == b'.' || c == b'e' || c == b'E' || c.is_ascii_digit())
                    {
                        self.bump();
                    }
                    Ok(())
                }
                Some(other) => Err(format!("unexpected byte {:#x} while skipping", other)),
                None => Err("unexpected EOF while skipping".to_string()),
            }
        }
    }

    // ---- tree builders -----------------------------------------------------

    fn build_full_tree(state: &FormState) -> Subtree {
        let cat_idx = CATEGORIES
            .iter()
            .position(|c| *c == state.category)
            .unwrap_or(0);

        // Root: wrapping div. Children: fields group + envelope wrap.
        let mut nodes: Vec<ViewNode> = Vec::new();

        // Input elements — <input>, <input>, <textarea>, <select>, <input type=checkbox>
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
                // <textarea>'s value is its child text, not an attribute
                // — but the SetProperty patches all rewrite `.value`, so
                // the attribute is only for SSR / no-JS fallback.
            ],
            children: vec![format!("{MESSAGE_INPUT_ID}:text")],
        });
        let message_text = ViewNode::Text(TextNode {
            id: format!("{MESSAGE_INPUT_ID}:text"),
            value: state.message.clone(),
        });

        // Build select options as children of the select.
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

        // Envelope element — a <code> whose text content is the JSON
        // envelope. The browser reads .textContent on freeze.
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
            value: serialize_envelope(state),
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
