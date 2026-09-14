//! Data-table component. Implements the strategy doc's
//! `<DataTable source="customers"/>` pitch: one component owns the
//! query interface, the rendered view, the sort/filter state, and
//! the fixture dataset.
//!
//! # Two exported interfaces, one shared state
//!
//! * `wasmos:data-table/data-table` — domain shape (`rows`,
//!   `column-schema`, `sort-by`, `add-filter`). Not driven by the
//!   browser demo directly; exists to make the pitch concrete at
//!   the WIT boundary.
//! * `wasmos:ui/reactive-view` — the rendered view path. `mount`
//!   returns a session; `snapshot` produces the full table subtree;
//!   `command` (name = "sort", "clear-sort", "filter-plan",
//!   "clear-filter") mutates the shared state and broadcasts a
//!   `PatchSet` that replaces the tbody + updates the meta row.
//!
//! Both interfaces read/write the same `DataTableState` — a thread-
//! local, since wasm32 is single-threaded. There's only one logical
//! instance (the "customers" dataset); the D-006 registry pattern
//! from the counter would be overkill for a demo that names its
//! dataset once.
//!
//! # Why versioned node IDs
//!
//! DomPatcher rejects a subtree that contains an id already in its
//! cache (`packages/dom-patcher/src/patcher.ts::#tryBuild`). That
//! check runs in Phase A, before the old subtree's eviction in
//! Phase B, so a naive "always emit `dt:tbody`" would collide with
//! itself on every sort. Every replaced tbody gets a fresh
//! `dt:tbody-v{generation}` prefix; rows and cells beneath inherit it.
//!
//! # `part=` attributes — <vela-table> integration
//!
//! Every table node the capsule emits carries a `part=` attribute
//! whose value matches the vocabulary in
//! `packages/components-core/src/vela-table.ts`:
//!
//!   `<table part="root">`, `<thead part="head">`,
//!   `<tr part="header-row">`, `<th part="header-cell">`,
//!   `<tbody part="body">`, `<tr part="row">`, `<td part="cell">`.
//!
//! Each `<th>` also carries a `<span part="sort-indicator">` child;
//! its text node is updated by the refresh op that fires on
//! `sort` / `clear-sort` commands (see `build_refresh_ops`). The
//! vela-table wrapper (see the components-core doc header) picks up
//! these attributes and applies theme-token-backed CSS via a
//! light-DOM stylesheet — the mount div stays owned by the
//! DomPatcher.

#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "datatable",
        path: "wit",
        generate_all,
    });

    use std::cell::RefCell;
    use std::sync::atomic::{AtomicU64, Ordering};

    use exports::wasmos::data_table::data_table::{
        CellValue, Column, Filter, Guest as DataTableGuest, Row,
        SortDir as DomainSortDir,
    };
    use exports::wasmos::ui::reactive_view::{
        Attribute, CommandAcceptedResult, CommandRejectedResult, CommandResult, ElementNode,
        Guest as ReactiveGuest, GuestViewSession, LeafValue, MountRequest, PatchOperation,
        PatchSet, PayloadField, ReplaceNodeOp, SetTextOp, Subtree, TextNode, UiCommand, Version,
        ViewError, ViewMetadata, ViewNode, ViewSession as ExportedViewSession, ViewSnapshot,
    };

    static NEXT_VIEW_SEQ: AtomicU64 = AtomicU64::new(1);

    thread_local! {
        static STATE: RefCell<DataTableState> = RefCell::new(DataTableState::seeded());
    }

    // ------------------------------------------------------------------
    // Shared state
    // ------------------------------------------------------------------

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SortDir {
        Asc,
        Desc,
    }

    impl SortDir {
        fn label(&self) -> &'static str {
            match self {
                SortDir::Asc => "asc",
                SortDir::Desc => "desc",
            }
        }
    }

    #[derive(Clone, Debug)]
    struct Customer {
        id: String,
        name: String,
        email: String,
        plan: String,
        joined_at: String,
        monthly_spend: i64,
    }

    /// Column key -> label. Positional-alignment contract with `Row.cells`.
    const COLUMNS: &[(&str, &str)] = &[
        ("id", "id"),
        ("name", "name"),
        ("email", "email"),
        ("plan", "plan"),
        ("joined_at", "joined"),
        ("monthly_spend", "monthly $"),
    ];

    struct DataTableState {
        dataset: Vec<Customer>,
        sort: Option<(String, SortDir)>,
        filters: Vec<(String, String)>,
        generation: u32,
        version: u64,
        view_id: String,
        writers: Vec<wit_bindgen::StreamWriter<PatchSet>>,
    }

    impl DataTableState {
        fn seeded() -> Self {
            Self {
                dataset: fixture(),
                sort: None,
                filters: Vec::new(),
                generation: 0,
                version: 0,
                view_id: format!("dt-{}", NEXT_VIEW_SEQ.fetch_add(1, Ordering::Relaxed)),
                writers: Vec::new(),
            }
        }

        /// Rows after filters and sort. The reactive-view path
        /// prefixes emitted node ids with the current `generation`
        /// (so DomPatcher's cache never sees a collision); the
        /// domain-interface path here just cares about the values.
        fn view_rows(&self) -> Vec<Customer> {
            let mut rows: Vec<Customer> = self
                .dataset
                .iter()
                .filter(|c| {
                    self.filters
                        .iter()
                        .all(|(col, val)| cell_str(c, col).as_deref() == Some(val.as_str()))
                })
                .cloned()
                .collect();
            if let Some((col, dir)) = &self.sort {
                rows.sort_by(|a, b| {
                    let ord = compare_by_column(a, b, col);
                    if *dir == SortDir::Desc { ord.reverse() } else { ord }
                });
            }
            rows
        }

        fn meta_texts(&self) -> (String, String, String) {
            let sort_text = match &self.sort {
                None => "sort: none".to_string(),
                Some((col, dir)) => format!("sort: {} {}", col, dir.label()),
            };
            let filter_text = if self.filters.is_empty() {
                "filter: none".to_string()
            } else {
                let parts: Vec<String> = self
                    .filters
                    .iter()
                    .map(|(c, v)| format!("{}={}", c, v))
                    .collect();
                format!("filter: {}", parts.join(" AND "))
            };
            let count_text = format!("rows: {}", self.view_rows().len());
            (sort_text, filter_text, count_text)
        }
    }

    fn cell_str(c: &Customer, col: &str) -> Option<String> {
        match col {
            "id" => Some(c.id.clone()),
            "name" => Some(c.name.clone()),
            "email" => Some(c.email.clone()),
            "plan" => Some(c.plan.clone()),
            "joined_at" => Some(c.joined_at.clone()),
            "monthly_spend" => Some(c.monthly_spend.to_string()),
            _ => None,
        }
    }

    fn compare_by_column(a: &Customer, b: &Customer, col: &str) -> std::cmp::Ordering {
        match col {
            "id" => a.id.cmp(&b.id),
            "name" => a.name.cmp(&b.name),
            "email" => a.email.cmp(&b.email),
            "plan" => a.plan.cmp(&b.plan),
            "joined_at" => a.joined_at.cmp(&b.joined_at),
            "monthly_spend" => a.monthly_spend.cmp(&b.monthly_spend),
            _ => std::cmp::Ordering::Equal,
        }
    }

    fn cells_of(c: &Customer) -> Vec<CellValue> {
        vec![
            CellValue::Text(c.id.clone()),
            CellValue::Text(c.name.clone()),
            CellValue::Text(c.email.clone()),
            CellValue::Text(c.plan.clone()),
            CellValue::Text(c.joined_at.clone()),
            CellValue::Integer(c.monthly_spend),
        ]
    }

    fn cell_display(cell: &CellValue) -> String {
        match cell {
            CellValue::Text(s) => s.clone(),
            CellValue::Integer(i) => i.to_string(),
            CellValue::Number(n) => n.to_string(),
        }
    }

    // ------------------------------------------------------------------
    // reactive-view interface — mount + snapshot + patches
    // ------------------------------------------------------------------

    struct DataTable;

    impl ReactiveGuest for DataTable {
        type ViewSession = DataTableSession;

        fn list_instances() -> Vec<String> {
            // One implicit instance ("customers"); returned for the
            // D-006 diagnostic story.
            vec!["customers".to_string()]
        }

        async fn mount(request: MountRequest) -> Result<ExportedViewSession, ViewError> {
            if request.projection != "table" {
                return Err(ViewError::ProjectionNotFound(request.projection));
            }
            let (writer, reader) = wit_stream::new::<PatchSet>();
            STATE.with(|s| s.borrow_mut().writers.push(writer));
            Ok(ExportedViewSession::new(DataTableSession {
                reader: RefCell::new(Some(reader)),
                detached: RefCell::new(false),
            }))
        }
    }

    pub struct DataTableSession {
        reader: RefCell<Option<wit_bindgen::StreamReader<PatchSet>>>,
        detached: RefCell<bool>,
    }

    impl GuestViewSession for DataTableSession {
        fn metadata(&self) -> ViewMetadata {
            STATE.with(|s| {
                let s = s.borrow();
                ViewMetadata {
                    id: s.view_id.clone(),
                    application_instance: "wasmos-datatable-component/customers#customers"
                        .to_string(),
                    version: s.version,
                    placement: "browser".to_string(),
                }
            })
        }

        fn snapshot(&self) -> ViewSnapshot {
            STATE.with(|s| {
                let s = s.borrow();
                ViewSnapshot {
                    view: s.view_id.clone(),
                    version: s.version,
                    tree: build_full_tree(&s),
                }
            })
        }

        fn subscribe_patches(&self) -> wit_bindgen::StreamReader<PatchSet> {
            self.reader.borrow_mut().take().unwrap_or_else(|| {
                let (_, r) = wit_stream::new::<PatchSet>();
                r
            })
        }

        async fn command(&self, cmd: UiCommand) -> CommandResult {
            if *self.detached.borrow() {
                return CommandResult::Rejected(CommandRejectedResult {
                    code: "detached".to_string(),
                    message: "session is detached".to_string(),
                });
            }
            let current = STATE.with(|s| s.borrow().version);
            if let Some(expected) = cmd.expected_version
                && expected != current
            {
                return CommandResult::Conflict(current);
            }

            let mutated = STATE.with(|s| apply_command(&mut s.borrow_mut(), &cmd));
            let (patch, writers) = STATE.with(|s| {
                let mut st = s.borrow_mut();
                let from = st.version;
                let to = from + 1;
                st.version = to;
                let ops = if mutated { build_refresh_ops(&mut st) } else { Vec::new() };
                let patch = PatchSet {
                    view: st.view_id.clone(),
                    from_version: from,
                    to_version: to,
                    operations: ops,
                };
                let writers = st.writers.split_off(0);
                (patch, writers)
            });
            // Broadcast — same take/put dance as the counter uses so
            // we don't hold the RefCell borrow across await.
            let mut writers = writers;
            for w in writers.iter_mut() {
                let _ = w.write(vec![patch.clone()]).await;
            }
            STATE.with(|s| s.borrow_mut().writers.extend(writers));

            let command_id = format!("dt-{}-{}", patch.view, patch.to_version);
            CommandResult::Accepted(CommandAcceptedResult { command_id })
        }

        fn resynchronize(&self, _since: Version) -> ViewSnapshot {
            self.snapshot()
        }

        async fn cancel_command(&self, _idempotency_key: String) -> bool {
            // The datatable's `command` body applies mutations
            // synchronously and never yields — there's no window in
            // which a cancel-command could interpose. See the counter
            // component for the same rationale.
            false
        }

        fn detach(&self) {
            *self.detached.borrow_mut() = true;
            STATE.with(|s| s.borrow_mut().writers.clear());
        }
    }

    /// Mutate state per the command. Returns whether anything changed
    /// (drives whether we emit a non-empty patch).
    fn apply_command(state: &mut DataTableState, cmd: &UiCommand) -> bool {
        match cmd.name.as_str() {
            "sort" => {
                let col = payload_text(&cmd.payload, "column").unwrap_or_default();
                let dir_str = payload_text(&cmd.payload, "direction").unwrap_or_default();
                let dir = if dir_str == "desc" { SortDir::Desc } else { SortDir::Asc };
                let known = COLUMNS.iter().any(|(k, _)| *k == col);
                if !known {
                    return false;
                }
                let new = Some((col, dir));
                if state.sort == new {
                    return false;
                }
                state.sort = new;
                true
            }
            "clear-sort" => {
                if state.sort.is_none() {
                    return false;
                }
                state.sort = None;
                true
            }
            "filter-plan" => {
                let plan = payload_text(&cmd.payload, "plan").unwrap_or_default();
                let new = ("plan".to_string(), plan);
                // Replace any existing plan filter; keep other filters.
                let already = state
                    .filters
                    .iter()
                    .any(|(c, v)| c == &new.0 && v == &new.1);
                if already {
                    return false;
                }
                state.filters.retain(|(c, _)| c != "plan");
                state.filters.push(new);
                true
            }
            "clear-filter" => {
                if state.filters.is_empty() {
                    return false;
                }
                state.filters.clear();
                true
            }
            _ => false,
        }
    }

    /// Build the refresh patch's op list. Bumps `generation` so the
    /// new tbody id doesn't collide with the previous one in
    /// DomPatcher's cache; every row/cell/text id under the new
    /// tbody uses the bumped-generation prefix.
    ///
    /// In addition to the tbody+meta refresh, one SetText op fires
    /// per column so the `<span part="sort-indicator">` under every
    /// `<th>` reflects the current sort state (empty for unsorted
    /// columns, " ↓" / " ↑" for the sorted one). The header itself
    /// is static — only the indicator's text changes — so a full
    /// header replace-node isn't needed.
    fn build_refresh_ops(state: &mut DataTableState) -> Vec<PatchOperation> {
        let old_tbody_id = tbody_id(state.generation);
        state.generation += 1;
        let new_generation = state.generation;
        let new_tbody = build_tbody(state, new_generation);
        let (sort_text, filter_text, count_text) = state.meta_texts();
        let mut ops = Vec::with_capacity(4 + COLUMNS.len());
        ops.push(PatchOperation::ReplaceNode(ReplaceNodeOp {
            old: old_tbody_id,
            replace: new_tbody,
        }));
        ops.push(PatchOperation::SetText(SetTextOp {
            node: "dt:meta:sort:text".to_string(),
            value: sort_text,
        }));
        ops.push(PatchOperation::SetText(SetTextOp {
            node: "dt:meta:filter:text".to_string(),
            value: filter_text,
        }));
        ops.push(PatchOperation::SetText(SetTextOp {
            node: "dt:meta:count:text".to_string(),
            value: count_text,
        }));
        for (key, _) in COLUMNS.iter() {
            ops.push(PatchOperation::SetText(SetTextOp {
                node: format!("dt:hdr:{}:sort:text", key),
                value: sort_indicator_text(state, *key),
            }));
        }
        ops
    }

    /// Text content for a header cell's `<span part="sort-indicator">`.
    /// Empty when the column isn't the active sort target.
    fn sort_indicator_text(state: &DataTableState, column: &str) -> String {
        match &state.sort {
            Some((col, dir)) if col == column => match dir {
                SortDir::Asc => " \u{2191}".to_string(),
                SortDir::Desc => " \u{2193}".to_string(),
            },
            _ => String::new(),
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

    // ------------------------------------------------------------------
    // View tree construction
    // ------------------------------------------------------------------

    fn tbody_id(generation: u32) -> String {
        format!("dt:tbody-v{}", generation)
    }

    /// Full mount tree — meta row + table + initial tbody. Static
    /// ids on everything except the tbody subtree, which uses the
    /// current `generation`.
    fn build_full_tree(state: &DataTableState) -> Subtree {
        let (sort_text, filter_text, count_text) = state.meta_texts();
        let mut nodes: Vec<ViewNode> = Vec::new();

        // Root container.
        nodes.push(ViewNode::Element(ElementNode {
            id: "dt:root".to_string(),
            namespace: None,
            tag: "div".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "wasmos-datatable".to_string(),
                },
                Attribute {
                    name: "data-wasmos-node".to_string(),
                    value: "dt:root".to_string(),
                },
            ],
            children: vec!["dt:meta".to_string(), "dt:table".to_string()],
        }));

        // Meta bar.
        nodes.push(ViewNode::Element(ElementNode {
            id: "dt:meta".to_string(),
            namespace: None,
            tag: "div".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "wasmos-datatable__meta".to_string(),
                },
                Attribute {
                    name: "data-wasmos-node".to_string(),
                    value: "dt:meta".to_string(),
                },
            ],
            children: vec![
                "dt:meta:sort".to_string(),
                "dt:meta:filter".to_string(),
                "dt:meta:count".to_string(),
            ],
        }));
        push_meta_span(&mut nodes, "dt:meta:sort", sort_text);
        push_meta_span(&mut nodes, "dt:meta:filter", filter_text);
        push_meta_span(&mut nodes, "dt:meta:count", count_text);

        // Table shell.
        nodes.push(ViewNode::Element(ElementNode {
            id: "dt:table".to_string(),
            namespace: None,
            tag: "table".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "wasmos-datatable__table".to_string(),
                },
                Attribute {
                    name: "part".to_string(),
                    value: "root".to_string(),
                },
                Attribute {
                    name: "data-wasmos-node".to_string(),
                    value: "dt:table".to_string(),
                },
            ],
            children: vec!["dt:thead".to_string(), tbody_id(state.generation)],
        }));

        // Header.
        nodes.push(ViewNode::Element(ElementNode {
            id: "dt:thead".to_string(),
            namespace: None,
            tag: "thead".to_string(),
            attributes: vec![
                Attribute {
                    name: "part".to_string(),
                    value: "head".to_string(),
                },
                Attribute {
                    name: "data-wasmos-node".to_string(),
                    value: "dt:thead".to_string(),
                },
            ],
            children: vec!["dt:hdr".to_string()],
        }));
        let hdr_cell_ids: Vec<String> = COLUMNS
            .iter()
            .map(|(k, _)| format!("dt:hdr:{}", k))
            .collect();
        nodes.push(ViewNode::Element(ElementNode {
            id: "dt:hdr".to_string(),
            namespace: None,
            tag: "tr".to_string(),
            attributes: vec![
                Attribute {
                    name: "part".to_string(),
                    value: "header-row".to_string(),
                },
                Attribute {
                    name: "data-wasmos-node".to_string(),
                    value: "dt:hdr".to_string(),
                },
            ],
            children: hdr_cell_ids.clone(),
        }));
        for (i, (key, label)) in COLUMNS.iter().enumerate() {
            let cell_id = &hdr_cell_ids[i];
            let text_id = format!("{}:text", cell_id);
            let sort_id = format!("{}:sort", cell_id);
            let sort_text_id = format!("{}:text", sort_id);
            nodes.push(ViewNode::Element(ElementNode {
                id: cell_id.clone(),
                namespace: None,
                tag: "th".to_string(),
                attributes: vec![
                    Attribute {
                        name: "part".to_string(),
                        value: "header-cell".to_string(),
                    },
                    Attribute {
                        name: "data-column".to_string(),
                        value: (*key).to_string(),
                    },
                    Attribute {
                        name: "data-wasmos-node".to_string(),
                        value: cell_id.clone(),
                    },
                ],
                children: vec![text_id.clone(), sort_id.clone()],
            }));
            nodes.push(ViewNode::Text(TextNode {
                id: text_id,
                value: (*label).to_string(),
            }));
            // Sort indicator span — text is empty for unsorted columns
            // and " ↓" / " ↑" for the currently-sorted column. The
            // span is emitted for every header cell so refresh ops can
            // toggle its text via SetText (no ReplaceNode needed).
            nodes.push(ViewNode::Element(ElementNode {
                id: sort_id.clone(),
                namespace: None,
                tag: "span".to_string(),
                attributes: vec![
                    Attribute {
                        name: "part".to_string(),
                        value: "sort-indicator".to_string(),
                    },
                    Attribute {
                        name: "data-wasmos-node".to_string(),
                        value: sort_id.clone(),
                    },
                ],
                children: vec![sort_text_id.clone()],
            }));
            nodes.push(ViewNode::Text(TextNode {
                id: sort_text_id,
                value: sort_indicator_text(state, *key),
            }));
        }

        // Tbody — reuse the subtree builder so mount and replace-node
        // agree on structure.
        let tbody_subtree = build_tbody(state, state.generation);
        nodes.extend(tbody_subtree.nodes);

        Subtree {
            root: "dt:root".to_string(),
            nodes,
        }
    }

    fn push_meta_span(nodes: &mut Vec<ViewNode>, id: &str, text: String) {
        let text_id = format!("{}:text", id);
        nodes.push(ViewNode::Element(ElementNode {
            id: id.to_string(),
            namespace: None,
            tag: "span".to_string(),
            attributes: vec![
                Attribute {
                    name: "class".to_string(),
                    value: "wasmos-datatable__meta-item".to_string(),
                },
                Attribute {
                    name: "data-wasmos-node".to_string(),
                    value: id.to_string(),
                },
            ],
            children: vec![text_id.clone()],
        }));
        nodes.push(ViewNode::Text(TextNode {
            id: text_id,
            value: text,
        }));
    }

    /// Build a tbody subtree at the given `generation`. All ids
    /// inside are prefixed with the tbody id so a replace-node never
    /// collides with the outgoing subtree still in the patcher cache.
    fn build_tbody(state: &DataTableState, generation: u32) -> Subtree {
        let tbody_id = tbody_id(generation);
        let mut nodes: Vec<ViewNode> = Vec::new();
        let rows = state.view_rows();
        let row_ids: Vec<String> = rows
            .iter()
            .map(|c| format!("{}:row:{}", tbody_id, c.id))
            .collect();

        nodes.push(ViewNode::Element(ElementNode {
            id: tbody_id.clone(),
            namespace: None,
            tag: "tbody".to_string(),
            attributes: vec![
                Attribute {
                    name: "part".to_string(),
                    value: "body".to_string(),
                },
                Attribute {
                    name: "data-wasmos-node".to_string(),
                    value: tbody_id.clone(),
                },
                Attribute {
                    name: "data-row-count".to_string(),
                    value: rows.len().to_string(),
                },
            ],
            children: row_ids.clone(),
        }));

        for (row, row_id) in rows.iter().zip(row_ids.iter()) {
            let cells = cells_of(row);
            let cell_ids: Vec<String> = (0..cells.len())
                .map(|i| format!("{}:cell:{}", row_id, i))
                .collect();
            nodes.push(ViewNode::Element(ElementNode {
                id: row_id.clone(),
                namespace: None,
                tag: "tr".to_string(),
                attributes: vec![
                    Attribute {
                        name: "part".to_string(),
                        value: "row".to_string(),
                    },
                    Attribute {
                        name: "data-row-id".to_string(),
                        value: row.id.clone(),
                    },
                    Attribute {
                        name: "data-wasmos-node".to_string(),
                        value: row_id.clone(),
                    },
                ],
                children: cell_ids.clone(),
            }));
            for (i, cell) in cells.iter().enumerate() {
                let cell_id = &cell_ids[i];
                let text_id = format!("{}:text", cell_id);
                let (_, _) = COLUMNS[i];
                nodes.push(ViewNode::Element(ElementNode {
                    id: cell_id.clone(),
                    namespace: None,
                    tag: "td".to_string(),
                    attributes: vec![
                        Attribute {
                            name: "part".to_string(),
                            value: "cell".to_string(),
                        },
                        Attribute {
                            name: "data-column".to_string(),
                            value: COLUMNS[i].0.to_string(),
                        },
                        Attribute {
                            name: "data-wasmos-node".to_string(),
                            value: cell_id.clone(),
                        },
                    ],
                    children: vec![text_id.clone()],
                }));
                nodes.push(ViewNode::Text(TextNode {
                    id: text_id,
                    value: cell_display(cell),
                }));
            }
        }

        Subtree {
            root: tbody_id,
            nodes,
        }
    }

    // ------------------------------------------------------------------
    // data-table interface — read-side of the same state
    // ------------------------------------------------------------------

    impl DataTableGuest for DataTable {
        fn column_schema() -> Vec<Column> {
            COLUMNS
                .iter()
                .map(|(k, l)| Column {
                    key: (*k).to_string(),
                    label: (*l).to_string(),
                })
                .collect()
        }

        fn row_count() -> u32 {
            STATE.with(|s| s.borrow().view_rows().len() as u32)
        }

        fn rows(offset: u32, limit: u32) -> Vec<Row> {
            STATE.with(|s| {
                let rows = s.borrow().view_rows();
                let start = offset as usize;
                let end = (start + limit as usize).min(rows.len());
                if start >= rows.len() {
                    return Vec::new();
                }
                rows[start..end]
                    .iter()
                    .map(|c| Row {
                        id: c.id.clone(),
                        cells: cells_of(c),
                    })
                    .collect()
            })
        }

        fn current_sort() -> Option<(String, DomainSortDir)> {
            STATE.with(|s| {
                s.borrow().sort.as_ref().map(|(col, dir)| {
                    let d = match dir {
                        SortDir::Asc => DomainSortDir::Ascending,
                        SortDir::Desc => DomainSortDir::Descending,
                    };
                    (col.clone(), d)
                })
            })
        }

        fn current_filters() -> Vec<Filter> {
            STATE.with(|s| {
                s.borrow()
                    .filters
                    .iter()
                    .map(|(c, v)| Filter {
                        column: c.clone(),
                        value: v.clone(),
                    })
                    .collect()
            })
        }

        fn sort_by(column: String, dir: DomainSortDir) {
            STATE.with(|s| {
                let known = COLUMNS.iter().any(|(k, _)| *k == column);
                if !known {
                    return;
                }
                let mut st = s.borrow_mut();
                let d = match dir {
                    DomainSortDir::Ascending => SortDir::Asc,
                    DomainSortDir::Descending => SortDir::Desc,
                };
                st.sort = Some((column, d));
            });
        }

        fn clear_sort() {
            STATE.with(|s| s.borrow_mut().sort = None);
        }

        fn add_filter(f: Filter) {
            STATE.with(|s| {
                let mut st = s.borrow_mut();
                // Replace any prior filter on the same column.
                st.filters.retain(|(c, _)| c != &f.column);
                st.filters.push((f.column, f.value));
            });
        }

        fn clear_filters() {
            STATE.with(|s| s.borrow_mut().filters.clear());
        }
    }

    // ------------------------------------------------------------------
    // Fixture — 30 hand-picked "customers".
    // ------------------------------------------------------------------

    fn fixture() -> Vec<Customer> {
        // Names deliberately unsorted; a stable natural order plus a
        // mix of plans lets sort/filter demos show visible changes.
        const ROWS: &[(&str, &str, &str, &str, &str, i64)] = &[
            ("cust-001", "Ada Lovelace", "ada@example.com", "pro", "2022-01-14", 199),
            ("cust-002", "Grace Hopper", "grace@example.com", "enterprise", "2019-06-02", 2400),
            ("cust-003", "Alan Turing", "alan@example.com", "pro", "2021-11-30", 199),
            ("cust-004", "Katherine Johnson", "kjohnson@example.com", "free", "2024-03-11", 0),
            ("cust-005", "Linus Torvalds", "linus@example.com", "enterprise", "2018-08-21", 2400),
            ("cust-006", "Margaret Hamilton", "margaret@example.com", "pro", "2020-05-17", 199),
            ("cust-007", "Edsger Dijkstra", "edsger@example.com", "free", "2025-01-05", 0),
            ("cust-008", "Barbara Liskov", "liskov@example.com", "pro", "2020-09-09", 199),
            ("cust-009", "Donald Knuth", "knuth@example.com", "enterprise", "2017-12-01", 3200),
            ("cust-010", "Radia Perlman", "radia@example.com", "pro", "2023-02-19", 199),
            ("cust-011", "Vint Cerf", "vint@example.com", "enterprise", "2018-03-14", 2400),
            ("cust-012", "Sophie Wilson", "sophie@example.com", "free", "2024-11-22", 0),
            ("cust-013", "Tim Berners-Lee", "tim@example.com", "pro", "2021-07-08", 249),
            ("cust-014", "Anita Borg", "anita@example.com", "pro", "2020-01-30", 199),
            ("cust-015", "Ken Thompson", "ken@example.com", "enterprise", "2016-04-04", 3200),
            ("cust-016", "Frances Allen", "frances@example.com", "free", "2025-06-14", 0),
            ("cust-017", "Dennis Ritchie", "dennis@example.com", "enterprise", "2015-10-10", 3200),
            ("cust-018", "Adele Goldberg", "adele@example.com", "pro", "2022-08-22", 199),
            ("cust-019", "John McCarthy", "mccarthy@example.com", "pro", "2019-03-15", 249),
            ("cust-020", "Shafi Goldwasser", "shafi@example.com", "enterprise", "2020-11-11", 2400),
            ("cust-021", "Bjarne Stroustrup", "bjarne@example.com", "pro", "2018-07-27", 249),
            ("cust-022", "Ruzena Bajcsy", "ruzena@example.com", "free", "2025-02-02", 0),
            ("cust-023", "Alan Kay", "alan.kay@example.com", "enterprise", "2017-05-06", 2400),
            ("cust-024", "Andrew Yao", "yao@example.com", "pro", "2021-04-04", 199),
            ("cust-025", "Judea Pearl", "judea@example.com", "enterprise", "2019-09-18", 2400),
            ("cust-026", "Leslie Lamport", "lamport@example.com", "pro", "2020-06-06", 249),
            ("cust-027", "Frances Yao", "fyao@example.com", "free", "2025-04-04", 0),
            ("cust-028", "Butler Lampson", "butler@example.com", "enterprise", "2016-09-09", 3200),
            ("cust-029", "Manuel Blum", "blum@example.com", "pro", "2022-12-12", 199),
            ("cust-030", "Cynthia Dwork", "cynthia@example.com", "pro", "2023-05-20", 199),
        ];
        ROWS.iter()
            .map(|(id, name, email, plan, joined, spend)| Customer {
                id: (*id).to_string(),
                name: (*name).to_string(),
                email: (*email).to_string(),
                plan: (*plan).to_string(),
                joined_at: (*joined).to_string(),
                monthly_spend: *spend,
            })
            .collect()
    }

    export!(DataTable);
}
