//! Settings-pane guest component — the Phase-3 next-consumer for the
//! D-008 SSR + hydrate pipeline (per PLAN.md §14.3).
//!
//! Product-shaped: profile section (display name + email), locale
//! section (a `<select>`), notifications section (checkboxes), and an
//! appearance section (a light/dark/system preference). All state
//! rides the D-010 substrate so an envelope of `ContinuityEnvelope`
//! bytes carries the whole workload across a cold restart — the
//! reactive-view side and the freeze-restore side share one
//! `Rc<RefCell<Settings>>` (no shadow copies, per D-010 invariant).
//!
//! ## What's exercised beyond task-list
//!
//! - **Multi-section render.** Root is a `<div>` split into four
//!   `<section>`s with headers; each section holds two or three
//!   controls. Task-list is a single `<ul>` — this consumer proves
//!   the SSR emitter handles nested containers cleanly.
//! - **Multiple form-control node kinds.** `<input type="text">`,
//!   `<input type="email">`, `<select>` with `<option>` children, and
//!   `<input type="checkbox">` all appear in the initial subtree with
//!   `data-wnid` attributes and SSR-populated values / selected /
//!   checked attributes.
//! - **`SetProperty` patches on hydrated form controls.** Each
//!   command patch touches the same form field the user just
//!   interacted with — the browser observes the property update
//!   flowing back from the capsule without re-rendering the section.
//! - **A dark-theme signal in state.** `theme_preference` is one of
//!   `system` / `light` / `dark`; the browser reads it on hydrate and
//!   pins `data-theme` on `<html>` to match. Toggling it in-page
//!   updates the state AND the client-side theme without a mount
//!   re-render (uses the existing `setTheme` styling-runtime lane).
//!
//! ## D-010 shared-state invariant
//!
//! One `Settings` value per instance, one `Rc<RefCell<Settings>>` in
//! `SharedSettings`. Reactive-view `command()` borrows it mutably to
//! apply a mutation and then broadcasts a `PatchSet`; a subsequent
//! `freeze()` call borrows `&*state` and produces envelope bytes
//! reflecting exactly the fields the DOM shows. Restore is symmetric:
//! decode → verify integrity → replace `*state` in place.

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
        ComponentDigest, ComponentIdentity, Generation, SubstrateError, VelaComponentState,
        WorkloadId,
    };

    // --- getrandom stub -------------------------------------------------------
    //
    // Same shape as wasmos-form-workspace-component::__getrandom_v03_custom.
    // `wasm-continuity` pulls `uuid` v4/v7 which links `getrandom 0.3`; the
    // crate-local `.cargo/config.toml` sets `getrandom_backend="custom"` so
    // the linker binds to this zero-fill stub. No randomness path is
    // reached at runtime (workload_id is deterministic, integrity digest
    // is blake3 over canonical bytes).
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
        static REGISTRY: RefCell<HashMap<String, Rc<SharedSettings>>> =
            RefCell::new(HashMap::new());
        /// The instance the freeze-restore surface acts on. Set on
        /// every `mount()` (last-wins) — same single-slot pattern the
        /// form-workspace component uses. See D-010 in
        /// `docs/decisions.md` for the "future substrate revision may
        /// promote this to a named registry" note.
        static ACTIVE_SETTINGS: RefCell<Option<Rc<SharedSettings>>> =
            RefCell::new(None);
    }

    // ---- IDs ---------------------------------------------------------------
    // Constants (not lazy_static) so the Playwright spec and the browser
    // side can grep them.

    const ROOT_ID: &str = "settings-pane:root";
    const PROFILE_SECTION_ID: &str = "settings-pane:section:profile";
    const PROFILE_HEADING_ID: &str = "settings-pane:section:profile:heading";
    const PROFILE_HEADING_TEXT_ID: &str = "settings-pane:section:profile:heading:text";
    const NAME_INPUT_ID: &str = "settings-pane:field:display-name";
    const EMAIL_INPUT_ID: &str = "settings-pane:field:email";

    const LOCALE_SECTION_ID: &str = "settings-pane:section:locale";
    const LOCALE_HEADING_ID: &str = "settings-pane:section:locale:heading";
    const LOCALE_HEADING_TEXT_ID: &str = "settings-pane:section:locale:heading:text";
    const LANGUAGE_SELECT_ID: &str = "settings-pane:field:language";

    const NOTIFICATIONS_SECTION_ID: &str = "settings-pane:section:notifications";
    const NOTIFICATIONS_HEADING_ID: &str = "settings-pane:section:notifications:heading";
    const NOTIFICATIONS_HEADING_TEXT_ID: &str =
        "settings-pane:section:notifications:heading:text";
    const NOTIFY_EMAIL_ID: &str = "settings-pane:field:notify-email";
    const NOTIFY_PRODUCT_ID: &str = "settings-pane:field:notify-product";

    const APPEARANCE_SECTION_ID: &str = "settings-pane:section:appearance";
    const APPEARANCE_HEADING_ID: &str = "settings-pane:section:appearance:heading";
    const APPEARANCE_HEADING_TEXT_ID: &str = "settings-pane:section:appearance:heading:text";
    const THEME_SELECT_ID: &str = "settings-pane:field:theme-preference";

    const SUMMARY_ID: &str = "settings-pane:summary";
    const SUMMARY_TEXT_ID: &str = "settings-pane:summary:text";

    const LANGUAGES: &[(&str, &str)] = &[
        ("en", "English"),
        ("es", "Español"),
        ("fr", "Français"),
        ("de", "Deutsch"),
    ];
    const THEME_PREFERENCES: &[(&str, &str)] = &[
        ("system", "Match system"),
        ("light", "Light"),
        ("dark", "Dark"),
    ];

    // ---- Canonical state (D-010 invariant target) --------------------------

    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct Settings {
        display_name: String,
        email: String,
        language: String,
        notify_email: bool,
        notify_product: bool,
        /// One of `system`, `light`, `dark`. The browser reads this on
        /// hydrate and pins `<html data-theme="…">` before any script-
        /// driven repaint could flash. Toggling it here routes to
        /// `@wasmos/styling`'s `setTheme` on the browser side without
        /// a mount re-render.
        theme_preference: String,
        /// Monotonically-advancing "saved at" counter — a `save`
        /// command bumps it and the summary line reflects the new
        /// value. Proves the round-trip end-to-end (Playwright asserts
        /// `saved v1` after clicking Save).
        saved_generation: u64,
        // Substrate identity — travels in every envelope.
        workload_id: WorkloadId,
        generation: Generation,
    }

    impl Default for Settings {
        fn default() -> Self {
            Self {
                display_name: "Ada Lovelace".to_string(),
                email: "ada@example.com".to_string(),
                language: "en".to_string(),
                notify_email: true,
                notify_product: false,
                theme_preference: "system".to_string(),
                saved_generation: 0,
                // Deterministic bootstrap workload_id — 16 bytes of
                // ASCII so the demo's envelope bytes are byte-stable
                // without needing a randomness source. Mirrors the
                // form-workspace pattern (fworkspace0000v1).
                workload_id: WorkloadId::from_uuid(::uuid::Uuid::from_bytes(
                    *b"settingspane01!v",
                )),
                generation: Generation::zero(),
            }
        }
    }

    impl VelaComponentState for Settings {
        fn component_identity() -> ComponentIdentity {
            ComponentIdentity {
                name: "wasmos-settings-pane-component".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"wasmos-settings-pane-component@0.1.0"),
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

    // ---- Session plumbing --------------------------------------------------

    struct SharedSettings {
        view_id: String,
        instance_name: String,
        state: RefCell<Settings>,
        version: Cell<u64>,
        detached: Cell<bool>,
        writers: RefCell<Vec<wit_bindgen::StreamWriter<PatchSet>>>,
    }

    pub struct SettingsSession {
        shared: Rc<SharedSettings>,
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
    }

    impl SettingsSession {
        fn snapshot_now(&self) -> ViewSnapshot {
            ViewSnapshot {
                view: self.shared.view_id.clone(),
                version: self.shared.version.get(),
                tree: build_full_tree(&self.shared.state.borrow()),
            }
        }
    }

    struct SettingsPane;

    impl ProviderGuest for SettingsPane {
        type ViewSession = SettingsSession;

        fn list_instances() -> Vec<String> {
            REGISTRY.with(|r| r.borrow().keys().cloned().collect())
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "settings-pane" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            let name = request.instance_name.unwrap_or_else(|| {
                format!("anon-{}", NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed))
            });

            // Mount parameters — the SSR pass and the browser hydrate
            // pass MUST agree on these or the descriptor's snapshot
            // hash would diverge. The vite plugin passes the same
            // `theme` / `display-name` seed on both paths so a
            // browser-hint (`?theme=dark`) reaches the capsule before
            // the first snapshot is materialised.
            let initial_theme = request
                .parameters
                .iter()
                .find(|p| p.name == "theme")
                .map(|p| p.value.clone());
            let initial_display_name = request
                .parameters
                .iter()
                .find(|p| p.name == "display-name")
                .map(|p| p.value.clone());
            let initial_language = request
                .parameters
                .iter()
                .find(|p| p.name == "language")
                .map(|p| p.value.clone());

            let shared = REGISTRY.with(|r| -> Rc<SharedSettings> {
                let mut m = r.borrow_mut();
                if let Some(existing) = m.get(&name) {
                    Rc::clone(existing)
                } else {
                    let view_id = format!(
                        "settings-pane-{}",
                        NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)
                    );
                    let mut initial = Settings::default();
                    if let Some(theme) = initial_theme
                        && THEME_PREFERENCES.iter().any(|(k, _)| *k == theme)
                    {
                        initial.theme_preference = theme;
                    }
                    if let Some(dn) = initial_display_name
                        && !dn.is_empty()
                    {
                        initial.display_name = dn;
                    }
                    if let Some(lang) = initial_language
                        && LANGUAGES.iter().any(|(k, _)| *k == lang)
                    {
                        initial.language = lang;
                    }
                    let fresh = Rc::new(SharedSettings {
                        view_id,
                        instance_name: name.clone(),
                        state: RefCell::new(initial),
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
            ACTIVE_SETTINGS.with(|slot| {
                *slot.borrow_mut() = Some(Rc::clone(&shared));
            });

            Ok(ExportedViewSession::new(SettingsSession {
                shared,
                reader: RefCell::new(Some(reader)),
            }))
        }
    }

    impl GuestViewSession for SettingsSession {
        fn metadata(&self) -> ViewMetadata {
            ViewMetadata {
                id: self.shared.view_id.clone(),
                application_instance: format!(
                    "wasmos-settings-pane-component/settings-pane#{}",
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
            // Settings commands complete synchronously — no yield
            // window in which a cancel could interpose.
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

            let field_ops: Vec<PatchOperation> = match cmd.name.as_str() {
                "set-display-name" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    self.shared.state.borrow_mut().display_name = text.clone();
                    vec![property_op(NAME_INPUT_ID, "value", PropertyValue::Text(text))]
                }
                "set-email" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    self.shared.state.borrow_mut().email = text.clone();
                    vec![property_op(EMAIL_INPUT_ID, "value", PropertyValue::Text(text))]
                }
                "set-language" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    if !LANGUAGES.iter().any(|(k, _)| *k == text) {
                        return CommandResult::Rejected(CommandRejectedResult {
                            code: "bad-language".to_string(),
                            message: format!("unknown language '{text}'"),
                        });
                    }
                    self.shared.state.borrow_mut().language = text.clone();
                    vec![property_op(
                        LANGUAGE_SELECT_ID,
                        "value",
                        PropertyValue::Text(text),
                    )]
                }
                "set-notify-email" => {
                    let val = payload_boolean(&cmd.payload, "value").unwrap_or(false);
                    self.shared.state.borrow_mut().notify_email = val;
                    vec![property_op(
                        NOTIFY_EMAIL_ID,
                        "checked",
                        PropertyValue::Boolean(val),
                    )]
                }
                "set-notify-product" => {
                    let val = payload_boolean(&cmd.payload, "value").unwrap_or(false);
                    self.shared.state.borrow_mut().notify_product = val;
                    vec![property_op(
                        NOTIFY_PRODUCT_ID,
                        "checked",
                        PropertyValue::Boolean(val),
                    )]
                }
                "set-theme-preference" => {
                    let text = payload_text(&cmd.payload, "value").unwrap_or_default();
                    if !THEME_PREFERENCES.iter().any(|(k, _)| *k == text) {
                        return CommandResult::Rejected(CommandRejectedResult {
                            code: "bad-theme".to_string(),
                            message: format!("unknown theme preference '{text}'"),
                        });
                    }
                    self.shared.state.borrow_mut().theme_preference = text.clone();
                    vec![property_op(
                        THEME_SELECT_ID,
                        "value",
                        PropertyValue::Text(text),
                    )]
                }
                "save" => {
                    // "Saving" here just bumps a counter — a real
                    // capsule would flush to durable storage, but the
                    // demo's contract is "the summary line increments
                    // on every save," which is enough to prove the
                    // command round-trip. No field-property op — the
                    // summary refresh below carries the visible
                    // change.
                    let mut state = self.shared.state.borrow_mut();
                    state.saved_generation += 1;
                    vec![]
                }
                "reset" => {
                    // Restore defaults in-place. The bulk-update
                    // batches property ops for every field so the DOM
                    // catches up in one patch.
                    let mut state = self.shared.state.borrow_mut();
                    let defaults = Settings::default();
                    // Preserve identity and saved-generation across a
                    // reset — those aren't "settings" the user
                    // controls.
                    let workload_id = state.workload_id;
                    let generation = state.generation;
                    let saved_generation = state.saved_generation;
                    *state = defaults;
                    state.workload_id = workload_id;
                    state.generation = generation;
                    state.saved_generation = saved_generation;
                    let restored = state.clone();
                    drop(state);
                    vec![
                        property_op(
                            NAME_INPUT_ID,
                            "value",
                            PropertyValue::Text(restored.display_name),
                        ),
                        property_op(
                            EMAIL_INPUT_ID,
                            "value",
                            PropertyValue::Text(restored.email),
                        ),
                        property_op(
                            LANGUAGE_SELECT_ID,
                            "value",
                            PropertyValue::Text(restored.language),
                        ),
                        property_op(
                            NOTIFY_EMAIL_ID,
                            "checked",
                            PropertyValue::Boolean(restored.notify_email),
                        ),
                        property_op(
                            NOTIFY_PRODUCT_ID,
                            "checked",
                            PropertyValue::Boolean(restored.notify_product),
                        ),
                        property_op(
                            THEME_SELECT_ID,
                            "value",
                            PropertyValue::Text(restored.theme_preference),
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

            // Always follow up with a summary-line refresh — one line
            // of human-readable status the Playwright spec scrapes
            // to confirm the command reached the capsule.
            let mut operations = field_ops;
            let summary = summary_line(&self.shared.state.borrow());
            operations.push(PatchOperation::SetText(SetTextOp {
                node: SUMMARY_TEXT_ID.to_string(),
                value: summary,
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
                command_id: format!("settings-{}-{}", self.shared.view_id, new_version),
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
    // The second exported world reads / writes the same canonical
    // state as the reactive-view side (via ACTIVE_SETTINGS +
    // SharedSettings::state) — no shadow copies.
    impl FreezeRestoreGuest for SettingsPane {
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
                // snapshot() reflects the restored fields. Matches the
                // form-workspace shape.
                shared.version.set(shared.version.get() + 1);
                Ok(())
            })
        }

        fn workload_id() -> String {
            ACTIVE_SETTINGS.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| s.state.borrow().workload_id.to_string())
                    .unwrap_or_default()
            })
        }

        fn generation() -> u64 {
            ACTIVE_SETTINGS.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|s| s.state.borrow().generation.get())
                    .unwrap_or(0)
            })
        }
    }

    fn with_active<R>(f: impl FnOnce(&SharedSettings) -> Result<R, String>) -> Result<R, String> {
        ACTIVE_SETTINGS.with(|slot| {
            let borrow = slot.borrow();
            let shared = borrow.as_ref().ok_or_else(|| {
                "no active settings-pane instance — mount one first".to_string()
            })?;
            f(shared.as_ref())
        })
    }

    #[allow(dead_code)]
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

    fn property_op(node: &str, property: &str, value: PropertyValue) -> PatchOperation {
        PatchOperation::SetProperty(SetPropertyOp {
            node: node.to_string(),
            property: property.to_string(),
            value,
        })
    }

    fn summary_line(state: &Settings) -> String {
        let notif = match (state.notify_email, state.notify_product) {
            (true, true) => "email + product",
            (true, false) => "email only",
            (false, true) => "product only",
            (false, false) => "none",
        };
        let lang_label = LANGUAGES
            .iter()
            .find(|(k, _)| *k == state.language)
            .map(|(_, l)| *l)
            .unwrap_or("(unknown)");
        let theme_label = THEME_PREFERENCES
            .iter()
            .find(|(k, _)| *k == state.theme_preference)
            .map(|(_, l)| *l)
            .unwrap_or("(unknown)");
        format!(
            "{name} — {email} — {lang} — notifications: {notif} — theme: {theme} — saved v{gen}",
            name = state.display_name,
            email = state.email,
            lang = lang_label,
            notif = notif,
            theme = theme_label,
            gen = state.saved_generation,
        )
    }

    // ---- tree builders -----------------------------------------------------

    fn build_full_tree(state: &Settings) -> Subtree {
        let mut nodes: Vec<ViewNode> = Vec::new();

        // Profile section.
        let profile_heading_text = ViewNode::Text(TextNode {
            id: PROFILE_HEADING_TEXT_ID.to_string(),
            value: "Profile".to_string(),
        });
        let profile_heading = ViewNode::Element(ElementNode {
            id: PROFILE_HEADING_ID.to_string(),
            namespace: None,
            tag: "h2".to_string(),
            attributes: vec![Attribute {
                name: "class".to_string(),
                value: "settings-pane-heading".to_string(),
            }],
            children: vec![PROFILE_HEADING_TEXT_ID.to_string()],
        });
        let name_input = ViewNode::Element(ElementNode {
            id: NAME_INPUT_ID.to_string(),
            namespace: None,
            tag: "input".to_string(),
            attributes: vec![
                Attribute { name: "type".to_string(), value: "text".to_string() },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "field-display-name".to_string(),
                },
                Attribute {
                    name: "value".to_string(),
                    value: state.display_name.clone(),
                },
                Attribute {
                    name: "autocomplete".to_string(),
                    value: "off".to_string(),
                },
                Attribute {
                    name: "name".to_string(),
                    value: "display_name".to_string(),
                },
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
                Attribute {
                    name: "autocomplete".to_string(),
                    value: "off".to_string(),
                },
                Attribute { name: "name".to_string(), value: "email".to_string() },
            ],
            children: vec![],
        });
        let profile_section = ViewNode::Element(ElementNode {
            id: PROFILE_SECTION_ID.to_string(),
            namespace: None,
            tag: "section".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "settings-pane-section".to_string(),
                },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "section-profile".to_string(),
                },
            ],
            children: vec![
                PROFILE_HEADING_ID.to_string(),
                NAME_INPUT_ID.to_string(),
                EMAIL_INPUT_ID.to_string(),
            ],
        });

        // Locale section.
        let locale_heading_text = ViewNode::Text(TextNode {
            id: LOCALE_HEADING_TEXT_ID.to_string(),
            value: "Locale".to_string(),
        });
        let locale_heading = ViewNode::Element(ElementNode {
            id: LOCALE_HEADING_ID.to_string(),
            namespace: None,
            tag: "h2".to_string(),
            attributes: vec![Attribute {
                name: "class".to_string(),
                value: "settings-pane-heading".to_string(),
            }],
            children: vec![LOCALE_HEADING_TEXT_ID.to_string()],
        });
        let (lang_option_ids, lang_option_nodes) =
            build_option_list("settings-pane:field:language:option", LANGUAGES, &state.language);
        let language_select = ViewNode::Element(ElementNode {
            id: LANGUAGE_SELECT_ID.to_string(),
            namespace: None,
            tag: "select".to_string(),
            attributes: vec![
                Attribute {
                    name: "data-testid".to_string(),
                    value: "field-language".to_string(),
                },
                Attribute { name: "name".to_string(), value: "language".to_string() },
            ],
            children: lang_option_ids,
        });
        let locale_section = ViewNode::Element(ElementNode {
            id: LOCALE_SECTION_ID.to_string(),
            namespace: None,
            tag: "section".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "settings-pane-section".to_string(),
                },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "section-locale".to_string(),
                },
            ],
            children: vec![
                LOCALE_HEADING_ID.to_string(),
                LANGUAGE_SELECT_ID.to_string(),
            ],
        });

        // Notifications section.
        let notif_heading_text = ViewNode::Text(TextNode {
            id: NOTIFICATIONS_HEADING_TEXT_ID.to_string(),
            value: "Notifications".to_string(),
        });
        let notif_heading = ViewNode::Element(ElementNode {
            id: NOTIFICATIONS_HEADING_ID.to_string(),
            namespace: None,
            tag: "h2".to_string(),
            attributes: vec![Attribute {
                name: "class".to_string(),
                value: "settings-pane-heading".to_string(),
            }],
            children: vec![NOTIFICATIONS_HEADING_TEXT_ID.to_string()],
        });
        let notify_email = ViewNode::Element(ElementNode {
            id: NOTIFY_EMAIL_ID.to_string(),
            namespace: None,
            tag: "input".to_string(),
            attributes: checkbox_attrs("field-notify-email", "notify_email", state.notify_email),
            children: vec![],
        });
        let notify_product = ViewNode::Element(ElementNode {
            id: NOTIFY_PRODUCT_ID.to_string(),
            namespace: None,
            tag: "input".to_string(),
            attributes: checkbox_attrs(
                "field-notify-product",
                "notify_product",
                state.notify_product,
            ),
            children: vec![],
        });
        let notif_section = ViewNode::Element(ElementNode {
            id: NOTIFICATIONS_SECTION_ID.to_string(),
            namespace: None,
            tag: "section".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "settings-pane-section".to_string(),
                },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "section-notifications".to_string(),
                },
            ],
            children: vec![
                NOTIFICATIONS_HEADING_ID.to_string(),
                NOTIFY_EMAIL_ID.to_string(),
                NOTIFY_PRODUCT_ID.to_string(),
            ],
        });

        // Appearance section.
        let appearance_heading_text = ViewNode::Text(TextNode {
            id: APPEARANCE_HEADING_TEXT_ID.to_string(),
            value: "Appearance".to_string(),
        });
        let appearance_heading = ViewNode::Element(ElementNode {
            id: APPEARANCE_HEADING_ID.to_string(),
            namespace: None,
            tag: "h2".to_string(),
            attributes: vec![Attribute {
                name: "class".to_string(),
                value: "settings-pane-heading".to_string(),
            }],
            children: vec![APPEARANCE_HEADING_TEXT_ID.to_string()],
        });
        let (theme_option_ids, theme_option_nodes) = build_option_list(
            "settings-pane:field:theme-preference:option",
            THEME_PREFERENCES,
            &state.theme_preference,
        );
        let theme_select = ViewNode::Element(ElementNode {
            id: THEME_SELECT_ID.to_string(),
            namespace: None,
            tag: "select".to_string(),
            attributes: vec![
                Attribute {
                    name: "data-testid".to_string(),
                    value: "field-theme-preference".to_string(),
                },
                Attribute {
                    name: "name".to_string(),
                    value: "theme_preference".to_string(),
                },
            ],
            children: theme_option_ids,
        });
        let appearance_section = ViewNode::Element(ElementNode {
            id: APPEARANCE_SECTION_ID.to_string(),
            namespace: None,
            tag: "section".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "settings-pane-section".to_string(),
                },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "section-appearance".to_string(),
                },
            ],
            children: vec![
                APPEARANCE_HEADING_ID.to_string(),
                THEME_SELECT_ID.to_string(),
            ],
        });

        // Summary line — a `<code>` that displays the current
        // settings state as a single human-readable line. Refreshed
        // via SetText on every command.
        let summary_text = ViewNode::Text(TextNode {
            id: SUMMARY_TEXT_ID.to_string(),
            value: summary_line(state),
        });
        let summary = ViewNode::Element(ElementNode {
            id: SUMMARY_ID.to_string(),
            namespace: None,
            tag: "code".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "settings-pane-summary".to_string(),
                },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "summary".to_string(),
                },
            ],
            children: vec![SUMMARY_TEXT_ID.to_string()],
        });

        let root = ViewNode::Element(ElementNode {
            id: ROOT_ID.to_string(),
            namespace: None,
            tag: "div".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "settings-pane-root".to_string(),
                },
                Attribute {
                    name: "data-testid".to_string(),
                    value: "settings-pane-root".to_string(),
                },
                // Reflect the theme preference into the mount subtree
                // so the Playwright spec (and downstream CSS) can key
                // off it without waiting for the client-side theme
                // registrar to run.
                Attribute {
                    name: "data-theme-preference".to_string(),
                    value: state.theme_preference.clone(),
                },
            ],
            children: vec![
                PROFILE_SECTION_ID.to_string(),
                LOCALE_SECTION_ID.to_string(),
                NOTIFICATIONS_SECTION_ID.to_string(),
                APPEARANCE_SECTION_ID.to_string(),
                SUMMARY_ID.to_string(),
            ],
        });

        nodes.push(root);
        nodes.push(profile_section);
        nodes.push(profile_heading);
        nodes.push(profile_heading_text);
        nodes.push(name_input);
        nodes.push(email_input);
        nodes.push(locale_section);
        nodes.push(locale_heading);
        nodes.push(locale_heading_text);
        nodes.push(language_select);
        for n in lang_option_nodes {
            nodes.push(n);
        }
        nodes.push(notif_section);
        nodes.push(notif_heading);
        nodes.push(notif_heading_text);
        nodes.push(notify_email);
        nodes.push(notify_product);
        nodes.push(appearance_section);
        nodes.push(appearance_heading);
        nodes.push(appearance_heading_text);
        nodes.push(theme_select);
        for n in theme_option_nodes {
            nodes.push(n);
        }
        nodes.push(summary);
        nodes.push(summary_text);

        Subtree {
            root: ROOT_ID.to_string(),
            nodes,
        }
    }

    fn build_option_list(
        id_prefix: &str,
        options: &[(&str, &str)],
        selected: &str,
    ) -> (Vec<String>, Vec<ViewNode>) {
        let mut ids: Vec<String> = Vec::new();
        let mut nodes: Vec<ViewNode> = Vec::new();
        for (value, label) in options {
            let opt_id = format!("{id_prefix}:{value}");
            let opt_text_id = format!("{opt_id}:text");
            let mut attrs = vec![Attribute {
                name: "value".to_string(),
                value: (*value).to_string(),
            }];
            if *value == selected {
                attrs.push(Attribute {
                    name: "selected".to_string(),
                    value: "selected".to_string(),
                });
            }
            nodes.push(ViewNode::Element(ElementNode {
                id: opt_id.clone(),
                namespace: None,
                tag: "option".to_string(),
                attributes: attrs,
                children: vec![opt_text_id.clone()],
            }));
            nodes.push(ViewNode::Text(TextNode {
                id: opt_text_id,
                value: (*label).to_string(),
            }));
            ids.push(opt_id);
        }
        (ids, nodes)
    }

    fn checkbox_attrs(testid: &str, name: &str, checked: bool) -> Vec<Attribute> {
        let mut attrs = vec![
            Attribute { name: "type".to_string(), value: "checkbox".to_string() },
            Attribute {
                name: "data-testid".to_string(),
                value: testid.to_string(),
            },
            Attribute { name: "name".to_string(), value: name.to_string() },
        ];
        if checked {
            attrs.push(Attribute {
                name: "checked".to_string(),
                value: "checked".to_string(),
            });
        }
        attrs
    }

    export!(SettingsPane);
}
