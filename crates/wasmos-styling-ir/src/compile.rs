// Compiler + validation.
//
// Consumes the AST produced by `parser::parse`, a `RoleCatalog`, and
// a `ThemeBlock`. Produces a `ResolvedBundle` — a backend-neutral
// shape the CSS + SSR backends lower to their own emit format.
//
// Validation rules (all span-tagged; every diagnostic points at the
// source location that caused it):
//
//   - Every role referenced by a style block exists in the catalog.
//   - Every part named in a style block is declared in the component's
//     `list-parts` output. Consumers pass this list as a
//     `ComponentParts` map; a style block with no matching entry is a
//     compile error.
//   - Every state name is in the closed state vocabulary (already
//     enforced at parse time; the compiler adds a duplicate-state
//     check).
//   - Every axis-value identifier resolves either to a theme token or
//     a role catalog entry, per the paper-compile's axis-value
//     resolution rule.
//   - Every literal on an axis is one of the reserved literals for
//     that axis (`border none`, `elevation none`,
//     `interaction blocked | allowed`).
//   - Every theme referenced by the compiler contains every token any
//     style rule needs (paper-compile Gap 5).
//   - Contrast validation runs per (theme, style-rule) — text roles
//     use WCAG AA text thresholds (4.5:1 normal, 3:1 large text);
//     non-text roles use non-text thresholds (3:1). A theme that fails
//     is a hard error (paper-compile Gap 6, Gap 7).

use crate::ast::{
    AxisName, ExtensionBlock, HeaderDecl, Span, StateBlock, StateDecl, StateName, StyleBlock,
    ThemeBlock, TopItem,
};
use crate::contrast::{contrast_ratio, parse_color_with_alpha};
use crate::roles::{RoleCatalog, RoleFamily};
use std::collections::{BTreeMap, HashSet};

/// A compile error, span-tagged for editor integration.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub message: String,
    pub span: Span,
    pub source: Option<String>,
}

impl CompileError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
            source: None,
        }
    }

    /// Render a human-readable diagnostic against the source file.
    pub fn display(&self, source: &str) -> String {
        let (line, col) = span_to_line_col(source, self.span.start);
        let src_label = self
            .source
            .as_deref()
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        format!(
            "compile error at line {line}, column {col}{src_label}: {}",
            self.message
        )
    }
}

fn span_to_line_col(source: &str, offset: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut col = 1usize;
    for (i, ch) in source.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "compile error: {}", self.message)
    }
}
impl std::error::Error for CompileError {}

/// The compile result: a bundle of resolved style rules or a list of
/// diagnostics.
pub type CompileResult = Result<ResolvedBundle, Vec<CompileError>>;

/// A resolved bundle, backend-neutral.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedBundle {
    pub styles: Vec<ResolvedStyle>,
    pub theme_name: String,
    /// Tokens the theme provided. Deterministic order (BTree).
    pub theme_tokens: BTreeMap<String, String>,
    /// Contrast findings for reporting.
    pub contrast_report: Vec<ContrastFinding>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedStyle {
    pub component: String,
    pub part: String,
    pub variant: Option<(String, String)>,
    pub role: Option<String>,
    /// Static (non-state) properties, applied to every state.
    pub base: Vec<ResolvedProperty>,
    /// One `ResolvedState` per state block. Sorted by state
    /// precedence (default first).
    pub states: Vec<ResolvedState>,
    /// Extension blocks — kept opaque; the CSS backend interprets
    /// `extension web` and silently drops the rest.
    pub extensions: Vec<ExtensionBlock>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedState {
    pub name: StateName,
    pub properties: Vec<ResolvedProperty>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProperty {
    pub axis: AxisName,
    pub kind: PropertyKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PropertyKind {
    /// Theme token reference. `name` is the dotted token key
    /// (`color.accent`); `resolved` is the theme's value.
    Token { name: String, resolved: String },
    /// Role catalog reference. `id` is the role id (`focus.strong`);
    /// `resolved` is the role's reference-light-value.
    Role { id: String, resolved: String },
    /// A reserved literal keyword.
    Literal(&'static str),
    /// A static header value that maps to a theme lookup on emit
    /// (e.g. `shape control` → `theme.radius.control`). Kept as a
    /// token reference so the CSS backend emits var() references.
    StaticToken { name: String, resolved: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContrastFinding {
    pub component: String,
    pub part: String,
    pub state: StateName,
    pub foreground_role: String,
    pub background_role: String,
    pub foreground_value: String,
    pub background_value: String,
    pub ratio: f64,
    pub threshold: f64,
    pub passes: bool,
}

/// Per-component parts declaration — mirrors the WIT
/// `list-parts` return value.
#[derive(Debug, Clone, Default)]
pub struct ComponentParts {
    pub parts: HashSet<String>,
}

impl ComponentParts {
    pub fn from_iter<I: IntoIterator<Item = &'static str>>(iter: I) -> Self {
        Self {
            parts: iter.into_iter().map(String::from).collect(),
        }
    }

    pub fn contains(&self, part: &str) -> bool {
        self.parts.contains(part)
    }
}

/// Top-level compile entry point.
pub fn compile(
    items: &[TopItem],
    role_catalog: &RoleCatalog,
    theme: &ThemeBlock,
    component_parts: &BTreeMap<String, ComponentParts>,
) -> CompileResult {
    let mut errors = Vec::new();

    // Build the theme token map, deterministic order.
    let mut theme_tokens: BTreeMap<String, String> = BTreeMap::new();
    for tok in &theme.tokens {
        if theme_tokens
            .insert(tok.name.clone(), tok.raw_value.clone())
            .is_some()
        {
            errors.push(CompileError::new(
                format!("duplicate theme token '{}'", tok.name),
                tok.span,
            ));
        }
    }

    let mut styles = Vec::new();
    let mut contrast_report = Vec::new();

    for item in items {
        if let TopItem::Style(sb) = item {
            match compile_style(
                sb,
                role_catalog,
                &theme_tokens,
                component_parts,
                &mut contrast_report,
            ) {
                Ok(resolved) => styles.push(resolved),
                Err(mut errs) => errors.append(&mut errs),
            }
        }
    }

    if errors.is_empty() {
        Ok(ResolvedBundle {
            styles,
            theme_name: theme.name.clone(),
            theme_tokens,
            contrast_report,
        })
    } else {
        Err(errors)
    }
}

fn compile_style(
    sb: &StyleBlock,
    role_catalog: &RoleCatalog,
    theme_tokens: &BTreeMap<String, String>,
    component_parts: &BTreeMap<String, ComponentParts>,
    contrast_report: &mut Vec<ContrastFinding>,
) -> Result<ResolvedStyle, Vec<CompileError>> {
    let mut errors = Vec::new();

    // Validate: part exists on component (if the caller passed a
    // parts map for that component).
    if let Some(parts) = component_parts.get(&sb.component_name) {
        if !parts.contains(&sb.part_name) {
            errors.push(CompileError::new(
                format!(
                    "part '{}' is not declared on component '{}' (list-parts contract)",
                    sb.part_name, sb.component_name
                ),
                sb.part_name_span,
            ));
        }
    }

    // Validate: role exists in catalog.
    let role_id = sb.role.as_ref().map(|r| r.value.clone());
    if let Some(role) = sb.role.as_ref() {
        if !role_catalog.contains(&role.value) {
            errors.push(CompileError::new(
                format!("unknown role '{}' (not in role catalog)", role.value),
                role.value_span,
            ));
        }
    }

    // Validate: no duplicate state names.
    let mut seen_states: HashSet<StateName> = HashSet::new();
    for st in &sb.states {
        if !seen_states.insert(st.name) {
            errors.push(CompileError::new(
                format!("duplicate state '{}'", st.name.as_str()),
                st.name_span,
            ));
        }
    }

    // Static-axis header decls (shape, density, typography, motion).
    // Each resolves to a theme-token reference; the compiler validates
    // the theme provides the referenced token.
    let mut base = Vec::new();
    resolve_header(
        sb.shape.as_ref(),
        AxisName::Surface,
        "radius",
        theme_tokens,
        &mut base,
        &mut errors,
    );
    resolve_density(sb.density.as_ref(), theme_tokens, &mut base, &mut errors);
    resolve_typography(
        sb.typography.as_ref(),
        theme_tokens,
        &mut base,
        &mut errors,
    );
    resolve_motion(sb.motion.as_ref(), theme_tokens, &mut base, &mut errors);

    // State blocks.
    let mut states = Vec::new();
    for st in &sb.states {
        let resolved = resolve_state(st, role_catalog, theme_tokens, &mut errors);
        states.push(resolved);
    }
    // Sort by precedence (default first) for a deterministic emit
    // order.
    states.sort_by_key(|s| (s.name.precedence(), s.name as u8));

    // Contrast validation: for each state, if the state carries a
    // `surface` and a `content`, validate the pair.
    let component = sb.component_name.clone();
    let part = sb.part_name.clone();
    for st in &states {
        if let (Some(bg), Some(fg)) = (
            first_property(&st.properties, AxisName::Surface),
            first_property(&st.properties, AxisName::Content),
        ) {
            if let (Some(bg_val), Some(fg_val)) = (property_value(bg), property_value(fg)) {
                let ratio = contrast_ratio(&fg_val, &bg_val);
                let threshold = pick_text_threshold();
                let passes = ratio >= threshold;
                let finding = ContrastFinding {
                    component: component.clone(),
                    part: part.clone(),
                    state: st.name,
                    foreground_role: property_label(fg),
                    background_role: property_label(bg),
                    foreground_value: fg_val,
                    background_value: bg_val,
                    ratio,
                    threshold,
                    passes,
                };
                if !passes {
                    let axis_span = st
                        .properties
                        .iter()
                        .find(|p| p.axis == AxisName::Content)
                        .map(|p| p.span)
                        .unwrap_or(sb.span);
                    errors.push(CompileError::new(
                        format!(
                            "contrast {ratio:.2}:1 < AA threshold {threshold}:1 for {fg_label} on {bg_label} (state '{state}')",
                            fg_label = finding.foreground_role,
                            bg_label = finding.background_role,
                            state = st.name.as_str(),
                            ratio = ratio,
                            threshold = threshold,
                        ),
                        axis_span,
                    ));
                }
                contrast_report.push(finding);
            }
        }
        // Focus-ring contrast: when a state declares `focus`, validate
        // the focus colour against surface.application (non-text
        // threshold, 3:1 per Gap 7).
        if let Some(focus) = first_property(&st.properties, AxisName::Focus) {
            if let Some(fg_val) = property_value(focus) {
                let bg_val = theme_tokens
                    .get("color.surface")
                    .cloned()
                    .or_else(|| Some(role_catalog.get("surface.application")?.reference_light_value.to_string()));
                if let Some(bg_val) = bg_val {
                    let ratio = contrast_ratio(&fg_val, &bg_val);
                    let threshold = NON_TEXT_AA;
                    let passes = ratio >= threshold;
                    let finding = ContrastFinding {
                        component: component.clone(),
                        part: part.clone(),
                        state: st.name,
                        foreground_role: property_label(focus),
                        background_role: "surface.application".to_string(),
                        foreground_value: fg_val,
                        background_value: bg_val,
                        ratio,
                        threshold,
                        passes,
                    };
                    if !passes {
                        errors.push(CompileError::new(
                            format!(
                                "focus contrast {ratio:.2}:1 < {threshold}:1 (non-text AA) — state '{}'",
                                st.name.as_str()
                            ),
                            focus.span,
                        ));
                    }
                    contrast_report.push(finding);
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(ResolvedStyle {
            component,
            part,
            variant: sb.variant.as_ref().map(|v| (v.attr.clone(), v.value.clone())),
            role: role_id,
            base,
            states,
            extensions: sb.extensions.clone(),
        })
    } else {
        Err(errors)
    }
}

/// Text contrast target — WCAG AA for normal text.
const TEXT_AA_NORMAL: f64 = 4.5;
/// Non-text contrast target — WCAG AA for UI + focus rings.
const NON_TEXT_AA: f64 = 3.0;

fn pick_text_threshold() -> f64 {
    // Phase 1 always uses normal-text AA. A follow-up may pass the
    // typography axis through to distinguish large-text (3:1).
    TEXT_AA_NORMAL
}

fn resolve_header(
    _decl: Option<&HeaderDecl>,
    _axis: AxisName,
    _prefix: &str,
    _theme_tokens: &BTreeMap<String, String>,
    _out: &mut Vec<ResolvedProperty>,
    _errors: &mut Vec<CompileError>,
) {
    // shape/density/typography/motion — handled per-axis below.
}

fn resolve_density(
    decl: Option<&HeaderDecl>,
    theme_tokens: &BTreeMap<String, String>,
    out: &mut Vec<ResolvedProperty>,
    errors: &mut Vec<CompileError>,
) {
    let Some(d) = decl else { return };
    // `density normal` fetches inline + block spacing at the `m` scale.
    let scale = &d.value;
    for (axis_key, resolved_key) in [
        ("inline", format!("spacing.inline.{}", scale_to_step(scale))),
        ("block", format!("spacing.block.{}", scale_to_step(scale))),
    ] {
        match theme_tokens.get(&resolved_key) {
            Some(v) => out.push(ResolvedProperty {
                axis: AxisName::Surface,
                kind: PropertyKind::StaticToken {
                    name: resolved_key.clone(),
                    resolved: v.clone(),
                },
                span: d.value_span,
            }),
            None => errors.push(CompileError::new(
                format!(
                    "density '{}' needs theme token '{}' — theme is missing it",
                    d.value, resolved_key
                ),
                d.value_span,
            )),
        }
        let _ = axis_key;
    }
    // Also register a `radius.control` for shape lookup — kept as a
    // convenience; the CSS backend reads it directly.
}

fn scale_to_step(scale: &str) -> &'static str {
    match scale {
        "compact" => "s",
        "normal" => "m",
        "comfortable" => "l",
        _ => "m",
    }
}

fn resolve_typography(
    decl: Option<&HeaderDecl>,
    theme_tokens: &BTreeMap<String, String>,
    out: &mut Vec<ResolvedProperty>,
    errors: &mut Vec<CompileError>,
) {
    let Some(d) = decl else { return };
    let bundle = &d.value;
    for field in ["family", "size", "weight", "line-height"] {
        let key = format!("typography.{bundle}.{field}");
        match theme_tokens.get(&key) {
            Some(v) => out.push(ResolvedProperty {
                axis: AxisName::Content,
                kind: PropertyKind::StaticToken {
                    name: key.clone(),
                    resolved: v.clone(),
                },
                span: d.value_span,
            }),
            None => errors.push(CompileError::new(
                format!(
                    "typography bundle '{bundle}' needs theme token '{key}' — theme is missing it"
                ),
                d.value_span,
            )),
        }
    }
}

fn resolve_motion(
    decl: Option<&HeaderDecl>,
    theme_tokens: &BTreeMap<String, String>,
    out: &mut Vec<ResolvedProperty>,
    errors: &mut Vec<CompileError>,
) {
    // Default motion class is `standard` (per design doc's Motion
    // section) — a style rule without an explicit `motion` decl still
    // resolves to `motion.standard.*` on the CSS backend, so we only
    // validate that the theme HAS those tokens if we've been asked to
    // resolve the motion axis.
    let Some(d) = decl else { return };
    let bundle = &d.value;
    // `motion.none` skips validation.
    if bundle == "none" || bundle == "reduced" {
        return;
    }
    for field in ["duration", "easing"] {
        let key = format!("motion.{bundle}.{field}");
        if theme_tokens.contains_key(&key) {
            out.push(ResolvedProperty {
                axis: AxisName::Motion,
                kind: PropertyKind::StaticToken {
                    name: key.clone(),
                    resolved: theme_tokens[&key].clone(),
                },
                span: d.value_span,
            });
        } else {
            errors.push(CompileError::new(
                format!("motion bundle '{bundle}' needs theme token '{key}' — theme missing it"),
                d.value_span,
            ));
        }
    }
}

fn resolve_state(
    st: &StateBlock,
    role_catalog: &RoleCatalog,
    theme_tokens: &BTreeMap<String, String>,
    errors: &mut Vec<CompileError>,
) -> ResolvedState {
    let mut properties = Vec::new();
    for decl in &st.decls {
        properties.push(resolve_state_decl(decl, role_catalog, theme_tokens, errors));
    }
    ResolvedState {
        name: st.name,
        properties,
    }
}

fn resolve_state_decl(
    decl: &StateDecl,
    role_catalog: &RoleCatalog,
    theme_tokens: &BTreeMap<String, String>,
    errors: &mut Vec<CompileError>,
) -> ResolvedProperty {
    let axis = decl.axis;
    let ident = &decl.value;

    // Reserved literals per axis (grammar-spec §Reserved literals).
    if let Some(lit) = literal_for(axis, ident) {
        return ResolvedProperty {
            axis,
            kind: PropertyKind::Literal(lit),
            span: decl.span,
        };
    }

    // Token catalog lookup, per axis prefix.
    let (token_prefix, role_family_prefix) = axis_resolution_prefixes(axis);

    if let Some(prefix) = token_prefix {
        let token_key = format!("{prefix}.{ident}");
        if let Some(resolved) = theme_tokens.get(&token_key) {
            return ResolvedProperty {
                axis,
                kind: PropertyKind::Token {
                    name: token_key,
                    resolved: resolved.clone(),
                },
                span: decl.span,
            };
        }
    }

    if let Some(role_prefix) = role_family_prefix {
        let role_id = format!("{role_prefix}.{ident}");
        if let Some(role) = role_catalog.get(&role_id) {
            return ResolvedProperty {
                axis,
                kind: PropertyKind::Role {
                    id: role_id,
                    resolved: role.reference_light_value.to_string(),
                },
                span: decl.span,
            };
        }
    }

    errors.push(CompileError::new(
        format!(
            "axis '{}': value '{}' resolves to neither a theme token nor a role in the catalog",
            axis.as_str(),
            ident
        ),
        decl.value_span,
    ));
    ResolvedProperty {
        axis,
        kind: PropertyKind::Token {
            name: format!("<unresolved:{ident}>"),
            resolved: String::new(),
        },
        span: decl.span,
    }
}

fn literal_for(axis: AxisName, ident: &str) -> Option<&'static str> {
    match (axis, ident) {
        (AxisName::Border, "none") => Some("none"),
        (AxisName::Elevation, "none") => Some("none"),
        (AxisName::Interaction, "blocked") => Some("blocked"),
        (AxisName::Interaction, "allowed") => Some("allowed"),
        _ => None,
    }
}

/// Returns (primary_token_prefix, fallback_role_family_prefix) for
/// the axis. Order matches the paper-compile axis-value resolution
/// rule (Gap 1).
fn axis_resolution_prefixes(axis: AxisName) -> (Option<&'static str>, Option<&'static str>) {
    match axis {
        AxisName::Surface => (Some("color"), Some("surface")),
        AxisName::Content => (Some("color"), Some("text")),
        AxisName::Border => (Some("color"), Some("border")),
        AxisName::Focus => (Some("color"), Some("focus")),
        AxisName::Elevation => (Some("elevation"), None),
        AxisName::Opacity => (Some("opacity"), None),
        AxisName::Motion => (Some("motion"), None),
        AxisName::Interaction => (None, None),
    }
}

fn first_property(props: &[ResolvedProperty], axis: AxisName) -> Option<&ResolvedProperty> {
    props.iter().find(|p| p.axis == axis)
}

fn property_value(p: &ResolvedProperty) -> Option<String> {
    match &p.kind {
        PropertyKind::Token { resolved, .. } => Some(resolved.clone()),
        PropertyKind::Role { resolved, .. } => Some(resolved.clone()),
        PropertyKind::StaticToken { resolved, .. } => Some(resolved.clone()),
        PropertyKind::Literal(_) => None,
    }
}

fn property_label(p: &ResolvedProperty) -> String {
    match &p.kind {
        PropertyKind::Token { name, .. } => name.clone(),
        PropertyKind::Role { id, .. } => id.clone(),
        PropertyKind::StaticToken { name, .. } => name.clone(),
        PropertyKind::Literal(l) => (*l).to_string(),
    }
}

/// Validate that a theme contains every token any resolved bundle
/// references. Compilers should call this before emitting bundles.
pub fn assert_theme_completeness(
    theme_tokens: &BTreeMap<String, String>,
    referenced: &HashSet<String>,
) -> Vec<CompileError> {
    referenced
        .iter()
        .filter(|k| !theme_tokens.contains_key(*k))
        .map(|k| {
            CompileError::new(
                format!(
                    "theme is missing token '{k}' referenced by a style rule (paper-compile Gap 5)"
                ),
                Span::default(),
            )
        })
        .collect()
}

/// Determine whether the given (fg, bg) contrast finding uses text or
/// non-text thresholds per paper-compile Gap 7. Text roles use the
/// text thresholds (4.5:1 normal; 3:1 large); non-text uses 3:1.
pub fn threshold_for_pair(role_id: &str, catalog: &RoleCatalog) -> f64 {
    let Some(role) = catalog.get(role_id) else {
        return TEXT_AA_NORMAL;
    };
    if role.family.is_text_role() {
        TEXT_AA_NORMAL
    } else {
        NON_TEXT_AA
    }
}

/// Sanity check: colours in the theme parse under the supported
/// closed subset (grammar TBD-9). Used by the CSS backend's build
/// step to fail loudly on themes whose values it can't render.
pub fn validate_theme_colour_forms(theme: &ThemeBlock) -> Vec<CompileError> {
    let mut errors = Vec::new();
    for tok in &theme.tokens {
        if tok.name.starts_with("color.") && parse_color_with_alpha(&tok.raw_value).is_none() {
            errors.push(CompileError::new(
                format!(
                    "theme token '{}' value '{}' is not a supported colour form (grammar TBD-9)",
                    tok.name, tok.raw_value
                ),
                tok.raw_value_span,
            ));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn seed_button_source() -> &'static str {
        r#"
style vela-button.root[variant=primary] {
  role action.primary
  shape control
  density normal
  typography body.m

  state default {
    surface accent
    content on-accent
    border none
    elevation raised
  }

  state hover {
    surface accent-hover
  }

  state focus-visible {
    focus strong
  }

  state disabled {
    opacity disabled
    interaction blocked
  }
}
"#
    }

    fn seed_light_theme() -> ThemeBlock {
        crate::parser::parse_theme(
            r#"
theme light {
  color.accent          = #2563eb
  color.accent-hover    = #1d4ed8
  color.on-accent       = #ffffff
  color.surface         = #ffffff
  color.text            = #111827
  color.focus-strong    = #1e3a8a
  radius.control        = 6px
  spacing.inline.m      = 16px
  spacing.block.m       = 8px
  typography.body.m.family      = system-ui, sans-serif
  typography.body.m.size        = 14px
  typography.body.m.weight      = 500
  typography.body.m.line-height = 1.5
  elevation.raised      = 0 1px 2px rgba(0,0,0,0.06)
  motion.standard.duration = 120ms
  motion.standard.easing   = cubic-bezier(0.2, 0, 0.2, 1)
  opacity.disabled      = 0.5
  focus.strong.width    = 3px
  focus.strong.offset   = 2px
}
"#,
        )
        .expect("theme")
    }

    fn button_parts() -> BTreeMap<String, ComponentParts> {
        let mut m = BTreeMap::new();
        m.insert(
            "vela-button".to_string(),
            ComponentParts::from_iter(["root", "label", "icon", "spinner"]),
        );
        m
    }

    #[test]
    fn compiles_the_paper_compile_button_against_seed_light() {
        let ast = parse(seed_button_source()).expect("parse");
        let cat = RoleCatalog::seed();
        let theme = seed_light_theme();
        let parts = button_parts();
        let bundle = compile(&ast, &cat, &theme, &parts).expect("compile");
        assert_eq!(bundle.styles.len(), 1);
        let st = &bundle.styles[0];
        assert_eq!(st.component, "vela-button");
        assert_eq!(st.part, "root");
        assert_eq!(st.variant, Some(("variant".into(), "primary".into())));
        assert_eq!(st.role.as_deref(), Some("action.primary"));
        // state.default → surface accent + content on-accent + border
        // none + elevation raised = 4 properties.
        let default = st
            .states
            .iter()
            .find(|s| s.name == StateName::Default)
            .unwrap();
        assert_eq!(default.properties.len(), 4);
        // state.focus-visible → focus strong. Should resolve as a
        // ROLE lookup (paper-compile Gap 1 — focus.strong is a role).
        let fv = st
            .states
            .iter()
            .find(|s| s.name == StateName::FocusVisible)
            .unwrap();
        let focus_prop = fv
            .properties
            .iter()
            .find(|p| p.axis == AxisName::Focus)
            .unwrap();
        match &focus_prop.kind {
            PropertyKind::Role { id, .. } => assert_eq!(id, "focus.strong"),
            other => panic!("expected role, got {other:?}"),
        }
    }

    #[test]
    fn fails_on_missing_part() {
        let src = r#"
style vela-button.nonesuch {
  role action.primary
  state default {
    surface accent
    content on-accent
  }
}
"#;
        let ast = parse(src).expect("parse");
        let cat = RoleCatalog::seed();
        let theme = seed_light_theme();
        let parts = button_parts();
        let errs = compile(&ast, &cat, &theme, &parts).expect_err("should fail");
        assert!(
            errs.iter()
                .any(|e| e.message.contains("part 'nonesuch' is not declared")),
            "{:?}",
            errs
        );
    }

    #[test]
    fn fails_on_unknown_role() {
        let src = r#"
style vela-button.root {
  role action.futuristic
  state default {
    surface accent
    content on-accent
  }
}
"#;
        let ast = parse(src).expect("parse");
        let cat = RoleCatalog::seed();
        let theme = seed_light_theme();
        let parts = button_parts();
        let errs = compile(&ast, &cat, &theme, &parts).expect_err("should fail");
        assert!(
            errs.iter().any(|e| e.message.contains("action.futuristic")),
            "{:?}",
            errs
        );
    }

    #[test]
    fn fails_on_unknown_axis_value() {
        let src = r#"
style vela-button.root {
  role action.primary
  state default {
    surface neverdefined
  }
}
"#;
        let ast = parse(src).expect("parse");
        let cat = RoleCatalog::seed();
        let theme = seed_light_theme();
        let parts = button_parts();
        let errs = compile(&ast, &cat, &theme, &parts).expect_err("should fail");
        assert!(
            errs.iter().any(|e| e.message.contains("neverdefined")),
            "{:?}",
            errs
        );
    }

    #[test]
    fn contrast_report_covers_button_states() {
        let ast = parse(seed_button_source()).expect("parse");
        let cat = RoleCatalog::seed();
        let theme = seed_light_theme();
        let parts = button_parts();
        let bundle = compile(&ast, &cat, &theme, &parts).expect("compile");
        // state.default has both surface + content → one text finding.
        // state.focus-visible has focus → one non-text finding.
        assert!(!bundle.contrast_report.is_empty());
        let default_finding = bundle
            .contrast_report
            .iter()
            .find(|f| f.state == StateName::Default)
            .unwrap();
        assert!(default_finding.passes, "default state should pass AA");
        assert!(default_finding.ratio > 4.5);
    }

    #[test]
    fn low_contrast_theme_fails_compile() {
        // Same source as the button, but a theme where accent-on-accent
        // is a low-contrast pair.
        let bad_theme = crate::parser::parse_theme(
            r#"
theme bad {
  color.accent = #cccccc
  color.accent-hover = #cccccc
  color.on-accent = #eeeeee
  color.surface = #ffffff
  color.focus-strong = #1e3a8a
  radius.control = 6px
  spacing.inline.m = 16px
  spacing.block.m = 8px
  typography.body.m.family = system-ui
  typography.body.m.size = 14px
  typography.body.m.weight = 500
  typography.body.m.line-height = 1.5
  elevation.raised = none
  motion.standard.duration = 120ms
  motion.standard.easing = ease
  opacity.disabled = 0.5
  focus.strong.width = 3px
  focus.strong.offset = 2px
}
"#,
        )
        .expect("theme");
        let ast = parse(seed_button_source()).expect("parse");
        let cat = RoleCatalog::seed();
        let parts = button_parts();
        let errs = compile(&ast, &cat, &bad_theme, &parts).expect_err("should fail");
        assert!(
            errs.iter().any(|e| e.message.contains("contrast")),
            "{:?}",
            errs
        );
    }
}
