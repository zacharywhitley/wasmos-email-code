    use super::{
        WitCapability, WitDivergence, WitProvider, WitResolutionExplanation, WitSystemGraph,
        WitSystemNode,
    };
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::fmt::Write as _;

    /// Format one [`WitProvider`] + its [`WitResolutionExplanation`] as
    /// the design §24 `wasmos explain <capability>` output:
    ///
    /// ```text
    /// Capability: component-model
    /// Requirement: required
    /// Underlying runtime: native provider unavailable
    /// Selected provider: wasmos:wasmcm@0.4.0
    /// Provenance: synthesized
    /// Reason: requirements satisfied, fallback permitted by policy
    /// ```
    ///
    /// `underlying_runtime_note` is the "native provider unavailable" /
    /// "native provider available" line from §24 — the caller supplies
    /// it because it depends on the machine graph, not on the
    /// resolution explanation. Pass `""` to omit the line entirely.
    #[must_use]
    pub fn render_explain(
        provider: &WitProvider,
        explanation: &WitResolutionExplanation,
        underlying_runtime_note: &str,
    ) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Capability: {}", explanation.capability);
        let _ = writeln!(
            out,
            "Requirement: {}",
            explanation.requested_class.as_str()
        );
        if !underlying_runtime_note.is_empty() {
            let _ = writeln!(out, "Underlying runtime: {underlying_runtime_note}");
        }
        let _ = writeln!(out, "Selected provider: {}", provider.id);
        let _ = writeln!(out, "Provenance: {}", provider.provenance.as_str());
        let _ = writeln!(out, "Reason: {}", explanation.reason);
        if !provider.trust.is_empty() {
            let _ = writeln!(out, "Trust: {}", provider.trust.describe());
        }
        if !explanation.rejected_candidates.is_empty() {
            out.push_str("Rejected:\n");
            for cand in &explanation.rejected_candidates {
                let _ = writeln!(out, "  - {} — {}", cand.provider, cand.reason);
            }
        }
        out
    }

    /// Render a single capability id + its trust/provenance summary as
    /// one line for the design §24 `wasmos capabilities` list.
    /// `bound_provider` is the currently-bound provider for this
    /// capability, if any.
    #[must_use]
    pub fn render_capability_line(
        cap: &WitCapability,
        bound_provider: Option<&WitProvider>,
    ) -> String {
        let mut out = String::new();
        let _ = write!(out, "{}", cap.id);
        if let Some(p) = bound_provider {
            let _ = write!(
                out,
                " -> {} [{}]",
                p.id,
                p.provenance.as_str()
            );
        } else {
            out.push_str(" -> (unbound)");
        }
        out.push('\n');
        out
    }

    /// Render the design §24 `wasmos capabilities` list — one line per
    /// capability + its bound provider (if any). Order matches the
    /// `Inspect::capabilities()` return order.
    #[must_use]
    pub fn render_capabilities(
        caps: &[WitCapability],
        providers: &[WitProvider],
    ) -> String {
        let mut out = String::from("capabilities\n");
        if caps.is_empty() {
            out.push_str("  (none registered)\n");
            return out;
        }
        for c in caps {
            let bound = providers.iter().find(|p| p.capability == c.id);
            let _ = write!(out, "  {}", render_capability_line(c, bound));
        }
        out
    }

    /// Render one [`WitSystemNode`] as a `wasmos inspect` line —
    /// capability, provider, provenance, state.
    #[must_use]
    pub fn render_system_node(n: &WitSystemNode) -> String {
        let provider = n.provider.as_deref().unwrap_or("(unbound)");
        let provenance = n
            .provenance
            .as_ref()
            .map_or("-", |p| p.as_str());
        format!(
            "  {} : {} -> {} [{}] ({})\n",
            n.id,
            n.capability,
            provider,
            provenance,
            n.state.as_str()
        )
    }

    /// Render one graph view (desired / resolved / running) as the
    /// design §24 `wasmos inspect` shape. `label` names the view
    /// ("desired-graph", "resolved-graph", "running-graph").
    #[must_use]
    pub fn render_system_graph(label: &str, g: &WitSystemGraph) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{label}");
        if g.nodes.is_empty() {
            out.push_str("  (no nodes)\n");
        } else {
            for n in &g.nodes {
                out.push_str(&render_system_node(n));
            }
        }
        if !g.divergence.is_empty() {
            out.push_str("divergence\n");
            for d in &g.divergence {
                out.push_str(&render_divergence(d));
            }
        }
        out
    }

    /// Render one [`WitDivergence`] as one line.
    #[must_use]
    pub fn render_divergence(d: &WitDivergence) -> String {
        format!(
            "  {} ({}): {}\n",
            d.capability,
            d.kind.as_str(),
            d.detail
        )
    }

    /// Render the ADR-014 Phase-8 Component-Model selection block,
    /// matching the text form documented in
    /// [`wasmos-cm-selector`](../../wasmos_cm_selector/index.html):
    ///
    /// ```text
    /// component-model:
    ///     provider: wasmtime-native
    /// ```
    ///
    /// or (Portable providers, which advertise a `core-runtime`):
    ///
    /// ```text
    /// component-model:
    ///     provider: wasmtime-core
    ///     core-runtime: wasmtime
    /// ```
    ///
    /// `None` — no selection made — renders as:
    ///
    /// ```text
    /// component-model:
    ///     provider: (unbound)
    /// ```
    ///
    /// Kept parallel to `wasmos_cm_selector::render_component_model_selection`
    /// so operator UX can read the same text via either the WIT-shape
    /// mirror or the raw `ProviderInfo`, without an implementation
    /// mismatch.
    #[must_use]
    pub fn render_component_model_selection(
        selection: Option<&super::WitComponentModelSelection>,
    ) -> String {
        let mut out = String::from("component-model:\n");
        match selection {
            None => out.push_str("    provider: (unbound)\n"),
            Some(s) => {
                let _ = writeln!(out, "    provider: {}", s.name);
                if let Some(core) = &s.core_runtime {
                    let _ = writeln!(out, "    core-runtime: {core}");
                }
            }
        }
        out
    }

    /// Convenience: pull unique bound-provider ids out of the running
    /// graph. Useful when a caller wants a quick summary without
    /// walking `providers()`. Kept here rather than on `Inspect`
    /// because it operates on the WIT shape.
    #[must_use]
    pub fn bound_provider_ids(g: &WitSystemGraph) -> Vec<String> {
        let mut ids: Vec<String> = g
            .nodes
            .iter()
            .filter_map(|n| n.provider.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }
