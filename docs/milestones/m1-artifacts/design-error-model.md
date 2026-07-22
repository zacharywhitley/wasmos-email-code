# wasmcm error & diagnostic model

**Crate choice up front:** `thiserror` in both library crates (structured `enum`, cheap `#[from]`, no boxing), `miette` for the CLI's rendering layer (spans → colored terminal frames, no library lock-in). `anyhow` never crosses a crate boundary — CLI-only, if at all.

---

## 1. Location — the shared substrate

Locations are their own crate (`wasmcm-loc`) so parser, validator, and future DWARF/source-map layers share one vocabulary.

```rust
/// Absolute byte offset into the *root* component's binary.
pub type ByteOffset = u32;

/// Half-open byte range [start, end).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Span { pub start: ByteOffset, pub end: ByteOffset }

/// Path through nested components: root is empty. Each hop is the
/// component-index inside its parent's component index space.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ComponentPath(pub SmallVec<[u32; 4]>);

/// Which top-level section (and, for section-7/8 entries, which index in it)
/// the error sits inside. `None` = preamble / between sections.
#[derive(Copy, Clone, Debug)]
pub struct SectionCtx {
    pub id: u8,                  // 0..=12
    pub entry_index: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Location {
    pub span: Span,
    pub section: Option<SectionCtx>,
    pub component_path: ComponentPath,
    /// Opaque handle a future SourceMap resolver can look up.
    pub source_ref: Option<SourceRef>,
}

/// Reserved surface for DWARF / `name` / custom debug sections. The parser
/// never populates this; a resolver layer enriches errors post-hoc.
#[derive(Clone, Debug)]
pub struct SourceRef(pub u64);
```

Span (not just offset) is mandatory — every decoder call already knows both the byte where it started reading a construct and where it stopped. Cheap to record, invaluable for CLI underlines.

---

## 2. `ParseError` — malformed bytes

```rust
#[derive(thiserror::Error, Debug)]
#[error("{kind} at {loc:?}")]
pub struct ParseError {
    pub kind: ParseErrorKind,
    pub loc: Location,
}

#[derive(thiserror::Error, Debug)]
pub enum ParseErrorKind {
    #[error("unexpected end of input; needed {needed} more byte(s) for {what}")]
    UnexpectedEof { needed: u32, what: &'static str },

    #[error("bad LEB128 for {what}: {reason}")]
    BadLeb128 { what: &'static str, reason: LebError },

    #[error("bad magic/version/layer in preamble (got {found:08x?})")]
    BadPreamble { found: [u8; 8] },

    #[error("unknown section id {0}")]
    UnknownSectionId(u8),

    #[error("section id {id} declared {declared} bytes, payload actually {actual}")]
    SectionSizeMismatch { id: u8, declared: u32, actual: u32 },

    #[error("unknown type discriminant 0x{0:02x} in {1}")]
    UnknownDiscriminant(u8, &'static str),   // "defvaltype", "canon", "sort", ...

    #[error("invalid UTF-8 in {what}")]
    BadUtf8 { what: &'static str },

    #[error("trailing bytes after component ({0} extra)")]
    TrailingGarbage(u32),
}

#[derive(Debug)] pub enum LebError { Overflow, Overlong, Truncated }
```

Note: `ParseErrorKind` is *never* boxed and *never* opaque — CLI diagnostics dispatch on the variant to compute a fix hint.

---

## 3. `ValidationError` — structurally correct, semantically wrong

```rust
#[derive(thiserror::Error, Debug)]
#[error("{kind} at {loc:?}")]
pub struct ValidationError {
    pub kind: ValidationErrorKind,
    pub loc: Location,
    /// Present iff the offending construct was already recorded during parsing.
    pub construct: Option<ConstructRef>,
}

/// Handle back into the parsed IR — an index into `parser::Component`'s
/// arenas. Lets the CLI cross-reference the source span AND print the
/// pretty-printed AST fragment.
#[derive(Copy, Clone, Debug)]
pub enum ConstructRef {
    Type(u32), Canon(u32), Import(u32), Export(u32),
    CoreInstance(u32), Instance(u32), Alias(u32),
}

#[derive(thiserror::Error, Debug)]
pub enum ValidationErrorKind {
    #[error("undefined {sort} index {idx} (index space size {size})")]
    IndexOutOfBounds { sort: Sort, idx: u32, size: u32 },

    #[error("type mismatch: expected {expected}, got {found}")]
    TypeMismatch { expected: TypeSummary, found: TypeSummary },

    #[error("externdesc kind mismatch: import declared {declared:?}, resolves to {actual:?}")]
    ExternKindMismatch { declared: SortTag, actual: SortTag },

    #[error("canonopt conflict: {a:?} and {b:?} cannot coexist")]
    CanonOptConflict { a: CanonOptTag, b: CanonOptTag },

    #[error("duplicate canonopt {0:?}")]
    CanonOptDuplicate(CanonOptTag),

    #[error("resource type expected for {what}, got non-resource typeidx {idx}")]
    NotAResource { what: &'static str, idx: u32 },

    #[error("record must be non-empty")]
    EmptyRecord,
    #[error("flags label count {0} out of range 1..=32")]
    FlagsArity(u32),
    #[error("duplicate label {0:?}")]
    DuplicateLabel(String),

    #[error("unsupported feature in v0.1: {0}")]
    UnsupportedFeature(FeatureGate),  // Async, Threads, Value, ErrorContext, ...

    #[error("outer alias `ct={ct}` escapes scope stack (depth {depth})")]
    OuterAliasEscapes { ct: u32, depth: u32 },
}
```

`TypeSummary` is a small `Display`-ready snapshot of the compared types — not the full IR — so error text stays under 200 chars.

---

## 4. Composition — validation borrows parse-time spans

The parser produces an `IR` where **every node carries its `Span`** (a `SpannedArena<T>` where `T` is stored alongside `Span`). The validator only reads that IR; when it detects a mismatch it clones the offending node's `Location` directly:

```rust
fn check_extern_kind(ir: &Ir, imp: ImportId) -> Result<(), ValidationError> {
    let node = ir.imports[imp];
    if node.declared_sort != node.resolved_sort {
        return Err(ValidationError {
            kind: ValidationErrorKind::ExternKindMismatch {
                declared: node.declared_sort, actual: node.resolved_sort,
            },
            loc: node.loc.clone(),                       // parse-time span
            construct: Some(ConstructRef::Import(imp.0)),
        });
    }
    Ok(())
}
```

No re-parsing, no offset arithmetic in validator code.

---

## 5. Result aliases — one per crate, plus a unified CLI enum

```rust
// wasmcm-parser
pub type ParseResult<T> = std::result::Result<T, ParseError>;

// wasmcm-validator
pub type ValidateResult<T> = std::result::Result<T, ValidationError>;

// wasmcm-cli (or wasmcm-diag)
#[derive(thiserror::Error, Debug)]
pub enum WasmcmError {
    #[error(transparent)] Parse(#[from] ParseError),
    #[error(transparent)] Validate(#[from] ValidationError),
    #[error("multiple issues ({0} error(s))")] Many(Diagnostics),
    #[error("io: {0}")] Io(#[from] std::io::Error),
}
```

Two aliases, not one. Parser errors and validation errors are structurally different (validation always has an IR handle option); collapsing them prematurely loses that.

---

## 6. Multi-error accumulation

```rust
#[derive(Debug, Default)]
pub struct Diagnostics {
    errors:   Vec<ValidationError>,
    warnings: Vec<ValidationError>,   // same type, filtered by severity()
    budget:   Option<usize>,          // stop after N errors; None = unbounded
}

impl Diagnostics {
    pub fn push(&mut self, e: ValidationError) -> ControlFlow<()> {
        self.errors.push(e);
        match self.budget { Some(n) if self.errors.len() >= n => ControlFlow::Break(()),
                            _ => ControlFlow::Continue(()) }
    }
    pub fn into_result(self) -> Result<(), WasmcmError> {
        if self.errors.is_empty() { Ok(()) } else { Err(WasmcmError::Many(self)) }
    }
}

pub trait Sink {
    fn report(&mut self, e: ValidationError) -> ControlFlow<()>;
}

pub struct BailSink;                 // returns Break on first error
pub struct AccumulateSink(pub Diagnostics);
```

The validator is written *once*, parameterised on `&mut dyn Sink`. `wasmcm inspect` passes `BailSink`; `wasmcm validate` passes `AccumulateSink` with `budget = Some(100)` to prevent runaway output.

Parse errors are always fatal — a corrupt LEB128 means you don't trust any subsequent offset, so parsing stays `Result`, no accumulator.

---

## Diagnostic rendering

```rust
pub trait Diagnostic {
    fn code(&self) -> &'static str;       // "WCM0007", "WCM1042", ...
    fn severity(&self) -> Severity;
    fn primary_span(&self) -> Span;
    fn labels(&self) -> Vec<(Span, String)>;
    fn help(&self) -> Option<String>;     // actionable hint
}
```

Both error types `impl Diagnostic`. The CLI has one function:

```rust
pub fn render(src: &[u8], d: &dyn Diagnostic, w: &mut dyn Write) -> io::Result<()>;
```

which under the hood is a thin `miette::Report` builder — but the trait keeps `miette` out of the library crates entirely. Error codes (`WCM<section><n>`) give users a stable string to grep docs for.