// AST types for the styling IR.
//
// Every node that a compile-time error can point at carries a `Span`
// (byte offset into the source). The parser produces this tree; the
// compiler traverses it against a theme + role catalog.

/// Byte-offset span into the parsed source. Half-open: `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// A single top-level item in a source file.
#[derive(Debug, Clone, PartialEq)]
pub enum TopItem {
    Style(StyleBlock),
    Theme(ThemeBlock),
    Adapter(AdapterBlock),
}

/// A style block: `style <component>.<part>[variant=<value>] { ... }`.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleBlock {
    pub span: Span,
    pub component_name: String,
    pub component_name_span: Span,
    pub part_name: String,
    pub part_name_span: Span,
    /// Optional variant clause (`[variant=primary]`).
    pub variant: Option<VariantClause>,
    /// Header declarations — each may appear at most once.
    pub role: Option<HeaderDecl>,
    pub shape: Option<HeaderDecl>,
    pub density: Option<HeaderDecl>,
    pub typography: Option<HeaderDecl>,
    pub motion: Option<HeaderDecl>,
    /// State blocks — one per named state.
    pub states: Vec<StateBlock>,
    /// Extension blocks — per backend, opaque to the core.
    pub extensions: Vec<ExtensionBlock>,
}

/// A `[variant=<value>]` clause on a style selector.
#[derive(Debug, Clone, PartialEq)]
pub struct VariantClause {
    pub span: Span,
    pub attr: String,
    pub value: String,
}

/// A single header declaration (`role action.primary`,
/// `shape control`, `typography body.m`, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct HeaderDecl {
    pub span: Span,
    pub keyword: String,
    /// The identifier value (possibly dotted, e.g. `action.primary`).
    pub value: String,
    pub value_span: Span,
}

/// A `state <name> { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct StateBlock {
    pub span: Span,
    pub name: StateName,
    pub name_span: Span,
    pub decls: Vec<StateDecl>,
}

/// Closed vocabulary of state names, per grammar-spec §State-names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StateName {
    Default,
    Hover,
    Active,
    Focus,
    FocusVisible,
    Disabled,
    Selected,
    Invalid,
    Loading,
    Dragging,
}

impl StateName {
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "default" => Self::Default,
            "hover" => Self::Hover,
            "active" => Self::Active,
            "focus" => Self::Focus,
            "focus-visible" => Self::FocusVisible,
            "disabled" => Self::Disabled,
            "selected" => Self::Selected,
            "invalid" => Self::Invalid,
            "loading" => Self::Loading,
            "dragging" => Self::Dragging,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Hover => "hover",
            Self::Active => "active",
            Self::Focus => "focus",
            Self::FocusVisible => "focus-visible",
            Self::Disabled => "disabled",
            Self::Selected => "selected",
            Self::Invalid => "invalid",
            Self::Loading => "loading",
            Self::Dragging => "dragging",
        }
    }

    /// Precedence order (lower = earlier in composition).
    /// `default → hover → active → focus-visible → disabled`. States
    /// not in that fixed set land at precedence -1 (never composed
    /// automatically in the reference CSS backend but still valid for
    /// consumers).
    pub fn precedence(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::Hover => 1,
            Self::Active => 2,
            Self::FocusVisible => 3,
            Self::Disabled => 4,
            _ => -1,
        }
    }
}

/// A single declaration inside a `state` block.
#[derive(Debug, Clone, PartialEq)]
pub struct StateDecl {
    pub span: Span,
    pub axis: AxisName,
    pub axis_span: Span,
    /// The identifier or literal after the axis.
    pub value: String,
    pub value_span: Span,
}

/// Closed set of core axes. Extending this set is a design-doc-scale
/// change (per grammar-spec TBD-5 resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AxisName {
    Surface,
    Content,
    Border,
    Focus,
    Elevation,
    Opacity,
    Motion,
    Interaction,
}

impl AxisName {
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "surface" => Self::Surface,
            "content" => Self::Content,
            "border" => Self::Border,
            "focus" => Self::Focus,
            "elevation" => Self::Elevation,
            "opacity" => Self::Opacity,
            "motion" => Self::Motion,
            "interaction" => Self::Interaction,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Surface => "surface",
            Self::Content => "content",
            Self::Border => "border",
            Self::Focus => "focus",
            Self::Elevation => "elevation",
            Self::Opacity => "opacity",
            Self::Motion => "motion",
            Self::Interaction => "interaction",
        }
    }
}

/// An extension block: `extension <backend> { ... }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionBlock {
    pub span: Span,
    pub backend: String,
    pub backend_span: Span,
    pub decls: Vec<ExtensionDecl>,
}

/// A single extension declaration inside an extension block.
///
/// The key may be dotted (e.g. `css-property.backdrop-filter`); the
/// value is opaque raw text until end-of-line (grammar TBD-7).
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionDecl {
    pub span: Span,
    pub key: String,
    pub key_span: Span,
    pub raw_value: String,
    pub raw_value_span: Span,
}

/// A theme block: `theme <name> { ... }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeBlock {
    pub span: Span,
    pub name: String,
    pub name_span: Span,
    pub tokens: Vec<TokenDecl>,
}

/// A single `<token-name> = <token-value>` declaration inside a theme.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenDecl {
    pub span: Span,
    /// The token name (possibly dotted, e.g. `color.accent`,
    /// `typography.body.m.family`).
    pub name: String,
    pub name_span: Span,
    /// The raw value text — the theme parser treats every token value
    /// as text and defers form-specific parsing to consumers. Trimmed.
    pub raw_value: String,
    pub raw_value_span: Span,
}

/// An adapter block: `adapter <name> { map <foreign> { ... } ... }`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdapterBlock {
    pub span: Span,
    pub name: String,
    pub name_span: Span,
    pub maps: Vec<MapBlock>,
}

/// A `map <foreign-tag> { ... }` block inside an adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct MapBlock {
    pub span: Span,
    pub foreign_tag: String,
    pub foreign_tag_span: Span,
    pub decls: Vec<MapDecl>,
}

/// A `part::<name> -> <component>.<part>` declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct MapDecl {
    pub span: Span,
    pub foreign_part: String,
    pub vela_component: String,
    pub vela_part: String,
}
