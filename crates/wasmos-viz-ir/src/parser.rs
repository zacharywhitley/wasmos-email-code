//! Hand-rolled recursive-descent parser for the Vela visualization IR.
//!
//! No `nom`, no `pest`. The grammar is small — see the module doc on
//! [`crate::lib`] and the authoritative spec at
//! `docs/viz-ir/grammar.md`. Hand-rolling matches the stance
//! [`wasmos-policy`](../../wasmos-policy) took for D-017 and lets
//! parse errors carry a plain `(line, column)` an editor extension
//! renders into red-squiggles.
//!
//! The parser is deliberately whitespace-insensitive (blocks are
//! `{ ... }`, list elements comma-separated); the styling-IR's
//! newline-significant rule was appropriate for property-per-line
//! CSS-ish shapes, but the viz IR reads more like Vega-Lite JSON so
//! comma-separated fields inside a block are the right ergonomic
//! choice. Comments are `#` to end-of-line (matching every other
//! Vela DSL).

use crate::ast::{
    ColumnSpec, ColumnType, InteractionAction, InteractionDecl, InteractionEvent,
    InteractionsBlock, MarkBinding, MarkDecl, MarkType, MarkValue, MarksBlock, SourceBlock, Span,
    StyleAxes, StyleAxisRole, StyleBlock, StylePadding, Visualization,
};

/// A parse error carrying the offending span. Rendered via
/// [`ParseError::display`] against the source text for a
/// `line X, column Y: msg` message an editor can jump to.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

impl ParseError {
    #[must_use]
    pub fn display(&self, source: &str) -> String {
        let (line, col) = span_to_line_col(source, self.span.start);
        format!(
            "parse error at line {line}, column {col}: {}",
            self.message
        )
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse error: {}", self.message)
    }
}

impl std::error::Error for ParseError {}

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

/// Parse a viz-IR source into a [`Visualization`]. Rejects a file
/// that contains anything other than one top-level `visualization
/// "..." { ... }` block — the Phase-3 grammar accepts exactly one
/// visualization per file for simple consumer wiring.
///
/// # Errors
///
/// Returns [`ParseError`] with an offending span for any syntax
/// deviation from `docs/viz-ir/grammar.md`.
pub fn parse(source: &str) -> Result<Visualization, ParseError> {
    let mut p = Parser::new(source);
    p.skip_ws_and_comments();
    let viz = p.parse_visualization()?;
    p.skip_ws_and_comments();
    if !p.eof() {
        return Err(p.err("unexpected trailing content after visualization block"));
    }
    Ok(viz)
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            match self.peek() {
                Some(ch) if ch.is_whitespace() => {
                    self.bump();
                }
                Some('#') => {
                    while let Some(ch) = self.peek() {
                        self.bump();
                        if ch == '\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn err(&self, msg: impl Into<String>) -> ParseError {
        ParseError {
            message: msg.into(),
            span: Span::new(self.pos, (self.pos + 1).min(self.src.len().max(self.pos))),
        }
    }

    fn expect_char(&mut self, ch: char, what: &str) -> Result<(), ParseError> {
        self.skip_ws_and_comments();
        match self.peek() {
            Some(c) if c == ch => {
                self.bump();
                Ok(())
            }
            Some(other) => Err(self.err(format!("expected '{ch}' ({what}), got '{other}'"))),
            None => Err(self.err(format!("expected '{ch}' ({what}), got end of file"))),
        }
    }

    fn parse_identifier(&mut self) -> Result<(String, Span), ParseError> {
        self.skip_ws_and_comments();
        let start = self.pos;
        let first = self
            .peek()
            .ok_or_else(|| self.err("expected identifier, got end of file"))?;
        if !first.is_ascii_alphabetic() {
            return Err(self.err(format!("expected identifier, got '{first}'")));
        }
        self.bump();
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                self.bump();
            } else {
                break;
            }
        }
        let end = self.pos;
        Ok((self.src[start..end].to_string(), Span::new(start, end)))
    }

    fn parse_keyword(&mut self, expected: &str) -> Result<Span, ParseError> {
        let start = self.pos;
        let (id, span) = self.parse_identifier()?;
        if id != expected {
            return Err(ParseError {
                message: format!("expected keyword '{expected}', got '{id}'"),
                span: Span::new(start, span.end),
            });
        }
        Ok(span)
    }

    fn parse_string_literal(&mut self) -> Result<(String, Span), ParseError> {
        self.skip_ws_and_comments();
        let start = self.pos;
        self.expect_char('"', "opening quote of string literal")?;
        let content_start = self.pos;
        let mut out = String::new();
        loop {
            let ch = self
                .peek()
                .ok_or_else(|| self.err("unterminated string literal"))?;
            if ch == '"' {
                break;
            }
            if ch == '\\' {
                self.bump();
                match self.bump() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        return Err(ParseError {
                            message: format!("unknown string escape: '\\{other}'"),
                            span: Span::new(self.pos - 1, self.pos),
                        });
                    }
                    None => {
                        return Err(self.err("unterminated escape at end of file"));
                    }
                }
            } else {
                self.bump();
                out.push(ch);
            }
        }
        let content_end = self.pos;
        // Ensure the raw source (with escapes) round-trips into `out`.
        // If nothing escaped, prefer the raw slice to preserve any
        // multi-byte chars the escape loop already visited.
        if out.is_empty() && content_end > content_start {
            out = self.src[content_start..content_end].to_string();
        }
        self.expect_char('"', "closing quote of string literal")?;
        let end = self.pos;
        Ok((out, Span::new(start, end)))
    }

    fn parse_number(&mut self) -> Result<(f64, Span), ParseError> {
        self.skip_ws_and_comments();
        let start = self.pos;
        // Optional leading '-'.
        if self.peek() == Some('-') {
            self.bump();
        }
        let has_digits = matches!(self.peek(), Some(c) if c.is_ascii_digit());
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                self.bump();
            } else {
                break;
            }
        }
        if self.peek() == Some('.') {
            self.bump();
            while let Some(ch) = self.peek() {
                if ch.is_ascii_digit() {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        if !has_digits && start == self.pos {
            return Err(self.err("expected number"));
        }
        let end = self.pos;
        let raw = &self.src[start..end];
        let n = raw.parse::<f64>().map_err(|e| ParseError {
            message: format!("invalid number '{raw}': {e}"),
            span: Span::new(start, end),
        })?;
        Ok((n, Span::new(start, end)))
    }

    // ---------------------------------------------------------------
    // Top-level: visualization "name" { ... }
    // ---------------------------------------------------------------

    fn parse_visualization(&mut self) -> Result<Visualization, ParseError> {
        let start = self.pos;
        self.parse_keyword("visualization")?;
        let (name, name_span) = self.parse_string_literal()?;
        self.expect_char('{', "opening visualization block")?;

        let mut sources = Vec::new();
        let mut marks = None;
        let mut interactions = None;
        let mut style = None;

        loop {
            self.skip_ws_and_comments();
            match self.peek() {
                Some('}') => break,
                None => {
                    return Err(self.err("unexpected end of file inside visualization block"));
                }
                _ => {}
            }
            let (kw, kw_span) = self.parse_identifier()?;
            match kw.as_str() {
                "source" => sources.push(self.parse_source_block(kw_span)?),
                "marks" => {
                    if marks.is_some() {
                        return Err(ParseError {
                            message: "duplicate 'marks' block".into(),
                            span: kw_span,
                        });
                    }
                    marks = Some(self.parse_marks_block(kw_span)?);
                }
                "interactions" => {
                    if interactions.is_some() {
                        return Err(ParseError {
                            message: "duplicate 'interactions' block".into(),
                            span: kw_span,
                        });
                    }
                    interactions = Some(self.parse_interactions_block(kw_span)?);
                }
                "style" => {
                    if style.is_some() {
                        return Err(ParseError {
                            message: "duplicate 'style' block".into(),
                            span: kw_span,
                        });
                    }
                    style = Some(self.parse_style_block(kw_span)?);
                }
                other => {
                    return Err(ParseError {
                        message: format!(
                            "unknown block '{other}'; expected one of source / marks / interactions / style"
                        ),
                        span: kw_span,
                    });
                }
            }
        }
        self.expect_char('}', "closing visualization block")?;
        let end = self.pos;
        Ok(Visualization {
            span: Span::new(start, end),
            name,
            name_span,
            sources,
            marks,
            interactions,
            style,
        })
    }

    fn parse_source_block(&mut self, kw_span: Span) -> Result<SourceBlock, ParseError> {
        let (name, name_span) = self.parse_identifier()?;
        self.expect_char('{', "opening source block")?;
        let mut query = String::new();
        let mut query_span = Span::default();
        let mut columns: Vec<ColumnSpec> = Vec::new();
        let mut seen_query = false;
        let mut seen_columns = false;
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some('}') {
                break;
            }
            let (field, field_span) = self.parse_identifier()?;
            self.expect_char(':', "':' after source-block field")?;
            match field.as_str() {
                "query" => {
                    if seen_query {
                        return Err(ParseError {
                            message: "duplicate 'query' field in source block".into(),
                            span: field_span,
                        });
                    }
                    seen_query = true;
                    let (val, span) = self.parse_string_literal()?;
                    query = val;
                    query_span = span;
                }
                "columns" => {
                    if seen_columns {
                        return Err(ParseError {
                            message: "duplicate 'columns' field in source block".into(),
                            span: field_span,
                        });
                    }
                    seen_columns = true;
                    columns = self.parse_columns_list()?;
                }
                other => {
                    return Err(ParseError {
                        message: format!(
                            "unknown source field '{other}'; expected 'query' or 'columns'"
                        ),
                        span: field_span,
                    });
                }
            }
            // Optional field-separator: comma or newline. Both are
            // accepted so the source block reads naturally in either
            // Vega-Lite-shaped or CSS-shaped source styles.
            self.eat_field_separator();
        }
        self.expect_char('}', "closing source block")?;
        if !seen_query {
            return Err(ParseError {
                message: "source block requires a 'query' field".into(),
                span: kw_span,
            });
        }
        if !seen_columns {
            return Err(ParseError {
                message: "source block requires a 'columns' field".into(),
                span: kw_span,
            });
        }
        let end = self.pos;
        Ok(SourceBlock {
            span: Span::new(kw_span.start, end),
            name,
            name_span,
            query,
            query_span,
            columns,
        })
    }

    fn parse_columns_list(&mut self) -> Result<Vec<ColumnSpec>, ParseError> {
        self.expect_char('[', "opening columns list")?;
        let mut columns = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some(']') {
                break;
            }
            let (name, name_span) = self.parse_identifier()?;
            self.expect_char(':', "':' after column name")?;
            let (type_str, type_span) = self.parse_identifier()?;
            let column_type = ColumnType::from_str(&type_str).ok_or_else(|| ParseError {
                message: format!(
                    "unknown column type '{type_str}'; expected one of string / number / boolean / temporal"
                ),
                span: type_span,
            })?;
            columns.push(ColumnSpec {
                span: Span::new(name_span.start, type_span.end),
                name,
                name_span,
                column_type,
                type_span,
            });
            self.skip_ws_and_comments();
            if self.peek() == Some(',') {
                self.bump();
            } else if self.peek() == Some(']') {
                break;
            } else {
                return Err(self.err("expected ',' or ']' in columns list"));
            }
        }
        self.expect_char(']', "closing columns list")?;
        Ok(columns)
    }

    fn parse_marks_block(&mut self, kw_span: Span) -> Result<MarksBlock, ParseError> {
        self.expect_char('{', "opening marks block")?;
        let mut marks = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some('}') {
                break;
            }
            let (mark_str, mark_span) = self.parse_identifier()?;
            let mark_type = MarkType::from_str(&mark_str).ok_or_else(|| ParseError {
                message: format!(
                    "unknown mark type '{mark_str}'; expected one of bar / line / scatter / area / point / arc (see docs/viz-ir/marks.md)"
                ),
                span: mark_span,
            })?;
            self.expect_char('{', "opening mark body")?;
            let bindings = self.parse_mark_bindings()?;
            self.expect_char('}', "closing mark body")?;
            marks.push(MarkDecl {
                span: Span::new(mark_span.start, self.pos),
                mark_type,
                mark_type_span: mark_span,
                bindings,
            });
            // Marks are separated by whitespace (a newline); a comma
            // is also accepted to give consumers coming from JSON a
            // familiar shape.
            self.eat_field_separator();
        }
        self.expect_char('}', "closing marks block")?;
        Ok(MarksBlock {
            span: Span::new(kw_span.start, self.pos),
            marks,
        })
    }

    fn parse_mark_bindings(&mut self) -> Result<Vec<MarkBinding>, ParseError> {
        let mut bindings = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some('}') {
                break;
            }
            let (channel, channel_span) = self.parse_identifier()?;
            self.expect_char(':', "':' after mark channel name")?;
            let value = self.parse_mark_value()?;
            let end = match &value {
                MarkValue::Column { span, .. } => span.end,
                MarkValue::RoleFn { span, .. } => span.end,
            };
            bindings.push(MarkBinding {
                span: Span::new(channel_span.start, end),
                channel,
                channel_span,
                value,
            });
            self.eat_field_separator();
        }
        Ok(bindings)
    }

    fn parse_mark_value(&mut self) -> Result<MarkValue, ParseError> {
        self.skip_ws_and_comments();
        let (first, span) = self.parse_identifier()?;
        self.skip_ws_and_comments();
        if self.peek() == Some('(') {
            // Role-function call.
            self.bump();
            self.skip_ws_and_comments();
            let (arg, arg_span) = self.parse_identifier()?;
            self.skip_ws_and_comments();
            self.expect_char(')', "closing role-function argument list")?;
            Ok(MarkValue::RoleFn {
                span: Span::new(span.start, self.pos),
                name: first,
                name_span: span,
                arg_column: arg,
                arg_span,
            })
        } else {
            Ok(MarkValue::Column {
                span,
                name: first,
            })
        }
    }

    fn parse_interactions_block(
        &mut self,
        kw_span: Span,
    ) -> Result<InteractionsBlock, ParseError> {
        self.expect_char('{', "opening interactions block")?;
        let mut interactions = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some('}') {
                break;
            }
            let (evt_str, evt_span) = self.parse_identifier()?;
            let event = InteractionEvent::from_str(&evt_str).ok_or_else(|| ParseError {
                message: format!(
                    "unknown interaction event '{evt_str}'; expected one of hover / click / brush"
                ),
                span: evt_span,
            })?;
            self.expect_char(':', "':' after interaction event")?;
            self.skip_ws_and_comments();
            let (act_str, act_span) = self.parse_identifier()?;
            let action = InteractionAction::from_str(&act_str).ok_or_else(|| ParseError {
                message: format!(
                    "unknown interaction action '{act_str}'; expected one of highlight-mark / emit-selection"
                ),
                span: act_span,
            })?;
            interactions.push(InteractionDecl {
                span: Span::new(evt_span.start, act_span.end),
                event,
                event_span: evt_span,
                action,
                action_span: act_span,
            });
            self.eat_field_separator();
        }
        self.expect_char('}', "closing interactions block")?;
        Ok(InteractionsBlock {
            span: Span::new(kw_span.start, self.pos),
            interactions,
        })
    }

    fn parse_style_block(&mut self, kw_span: Span) -> Result<StyleBlock, ParseError> {
        self.expect_char('{', "opening style block")?;
        let mut padding: Option<StylePadding> = None;
        let mut axes: Option<StyleAxes> = None;
        loop {
            self.skip_ws_and_comments();
            if self.peek() == Some('}') {
                break;
            }
            let (field, field_span) = self.parse_identifier()?;
            match field.as_str() {
                "padding" => {
                    self.expect_char(':', "':' after 'padding'")?;
                    let (val, span) = self.parse_number()?;
                    if padding.is_some() {
                        return Err(ParseError {
                            message: "duplicate 'padding' field in style block".into(),
                            span: field_span,
                        });
                    }
                    padding = Some(StylePadding {
                        span: Span::new(field_span.start, span.end),
                        value: val,
                        value_span: span,
                    });
                }
                "axes" => {
                    if axes.is_some() {
                        return Err(ParseError {
                            message: "duplicate 'axes' block in style block".into(),
                            span: field_span,
                        });
                    }
                    // `axes` uses a block-shaped syntax (`axes { ... }`)
                    // rather than a `:` — reads more like the styling
                    // IR's shape and disambiguates the role-list
                    // syntax from single-value fields.
                    self.expect_char('{', "opening axes block")?;
                    let axes_start = self.pos;
                    let mut roles = Vec::new();
                    loop {
                        self.skip_ws_and_comments();
                        if self.peek() == Some('}') {
                            break;
                        }
                        let (name, name_span) = self.parse_identifier()?;
                        roles.push(StyleAxisRole {
                            span: name_span,
                            name,
                        });
                        self.skip_ws_and_comments();
                        if self.peek() == Some(',') {
                            self.bump();
                        }
                    }
                    self.expect_char('}', "closing axes block")?;
                    axes = Some(StyleAxes {
                        span: Span::new(field_span.start, self.pos),
                        roles,
                    });
                    let _ = axes_start;
                }
                other => {
                    return Err(ParseError {
                        message: format!(
                            "unknown style field '{other}'; expected 'padding' or 'axes'"
                        ),
                        span: field_span,
                    });
                }
            }
            self.eat_field_separator();
        }
        self.expect_char('}', "closing style block")?;
        Ok(StyleBlock {
            span: Span::new(kw_span.start, self.pos),
            padding,
            axes,
        })
    }

    /// Eat an optional comma or trailing newline between fields.
    /// The parser is whitespace-insensitive elsewhere; this helper
    /// keeps the top-of-loop `if peek() == Some('}')` shape uniform.
    fn eat_field_separator(&mut self) {
        // Absorb inline whitespace up to the next non-space char.
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
        if self.peek() == Some(',') {
            self.bump();
        }
        // Then let skip_ws_and_comments handle newlines + comments
        // uniformly.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- Happy-path parses ----------

    #[test]
    fn parses_the_headline_example() {
        let src = r#"
visualization "requests" {
    source dataset {
        query: "SELECT bucket, service, latency FROM t"
        columns: [bucket: temporal, service: string, latency: number]
    }
    marks {
        bar {
            x: bucket
            y: latency
            fill: chart-categorical(service)
        }
    }
    interactions {
        hover: highlight-mark
        click: emit-selection
    }
    style {
        padding: 24
        axes { chart-axis-line, chart-grid }
    }
}
"#;
        let viz = parse(src).expect("parse");
        assert_eq!(viz.name, "requests");
        assert_eq!(viz.sources.len(), 1);
        let src_blk = &viz.sources[0];
        assert_eq!(src_blk.name, "dataset");
        assert_eq!(src_blk.columns.len(), 3);
        let marks = viz.marks.as_ref().expect("marks");
        assert_eq!(marks.marks.len(), 1);
        assert_eq!(marks.marks[0].mark_type, MarkType::Bar);
        assert_eq!(marks.marks[0].bindings.len(), 3);
        let inters = viz.interactions.as_ref().expect("interactions");
        assert_eq!(inters.interactions.len(), 2);
        assert_eq!(inters.interactions[0].event, InteractionEvent::Hover);
        assert_eq!(
            inters.interactions[1].action,
            InteractionAction::EmitSelection
        );
        let style = viz.style.as_ref().expect("style");
        assert_eq!(style.padding.as_ref().unwrap().value, 24.0);
        assert_eq!(style.axes.as_ref().unwrap().roles.len(), 2);
    }

    #[test]
    fn parses_minimal_visualization() {
        let src = r#"
visualization "min" {
    source ds {
        query: "SELECT x FROM t"
        columns: [x: number]
    }
    marks { point { x: x } }
}
"#;
        let viz = parse(src).expect("parse");
        assert_eq!(viz.name, "min");
        assert_eq!(viz.sources.len(), 1);
        assert!(viz.interactions.is_none());
        assert!(viz.style.is_none());
    }

    #[test]
    fn parses_all_mark_types() {
        for mt in ["bar", "line", "scatter", "area", "point", "arc"] {
            let src = format!(
                r#"visualization "m" {{
                    source d {{
                        query: "SELECT a, b FROM t"
                        columns: [a: number, b: number]
                    }}
                    marks {{ {mt} {{ x: a, y: b }} }}
                }}"#
            );
            let viz = parse(&src).unwrap_or_else(|e| panic!("mark {mt}: {}", e.display(&src)));
            assert_eq!(viz.marks.as_ref().unwrap().marks[0].mark_type.as_str(), mt);
        }
    }

    #[test]
    fn parses_all_column_types() {
        let src = r#"
visualization "c" {
    source d {
        query: "SELECT * FROM t"
        columns: [a: string, b: number, c: boolean, d: temporal]
    }
    marks { point { x: a } }
}
"#;
        let viz = parse(src).expect("parse");
        let cols = &viz.sources[0].columns;
        assert_eq!(cols[0].column_type, ColumnType::String);
        assert_eq!(cols[1].column_type, ColumnType::Number);
        assert_eq!(cols[2].column_type, ColumnType::Boolean);
        assert_eq!(cols[3].column_type, ColumnType::Temporal);
    }

    #[test]
    fn parses_all_interaction_actions() {
        let src = r#"
visualization "i" {
    source d { query: "s" columns: [x: number] }
    marks { point { x: x } }
    interactions {
        hover: highlight-mark
        click: emit-selection
        brush: emit-selection
    }
}
"#;
        let viz = parse(src).expect("parse");
        let inters = viz.interactions.unwrap().interactions;
        assert_eq!(inters.len(), 3);
        assert_eq!(inters[2].event, InteractionEvent::Brush);
    }

    #[test]
    fn parses_role_functions_for_all_scales() {
        for fn_name in ["chart-categorical", "chart-sequential", "chart-diverging"] {
            let src = format!(
                r#"visualization "r" {{
                    source d {{ query: "s" columns: [a: number, b: number] }}
                    marks {{ bar {{ x: a, y: b, fill: {fn_name}(a) }} }}
                }}"#
            );
            let viz = parse(&src).expect("parse");
            let binding = &viz.marks.unwrap().marks[0].bindings[2];
            match &binding.value {
                MarkValue::RoleFn { name, .. } => assert_eq!(name, fn_name),
                other => panic!("expected role fn, got {other:?}"),
            }
        }
    }

    #[test]
    fn parses_column_reference_without_role_fn() {
        let src = r#"
visualization "c" {
    source d { query: "s" columns: [x: number, y: number] }
    marks { line { x: x, y: y } }
}
"#;
        let viz = parse(src).expect("parse");
        let binding = &viz.marks.unwrap().marks[0].bindings[0];
        match &binding.value {
            MarkValue::Column { name, .. } => assert_eq!(name, "x"),
            other => panic!("expected column ref, got {other:?}"),
        }
    }

    #[test]
    fn parses_string_literal_with_escapes() {
        let src = r#"
visualization "e" {
    source d {
        query: "SELECT * FROM \"quoted\" WHERE a = 'b'"
        columns: [a: string]
    }
    marks { bar { x: a } }
}
"#;
        let viz = parse(src).expect("parse");
        assert!(viz.sources[0].query.contains("\"quoted\""));
    }

    #[test]
    fn parses_multiple_sources() {
        let src = r#"
visualization "multi" {
    source a { query: "SELECT 1" columns: [x: number] }
    source b { query: "SELECT 2" columns: [y: number] }
    marks { point { x: x } }
}
"#;
        let viz = parse(src).expect("parse");
        assert_eq!(viz.sources.len(), 2);
        assert_eq!(viz.sources[0].name, "a");
        assert_eq!(viz.sources[1].name, "b");
    }

    #[test]
    fn parses_comments_and_whitespace() {
        let src = r#"
# leading comment
visualization "c" {
    # inside a block
    source d {
        query: "s" # inline comment
        columns: [x: number]
    }
    marks { point { x: x } } # trailing
}
# trailing top-level comment
"#;
        let viz = parse(src).expect("parse");
        assert_eq!(viz.name, "c");
    }

    #[test]
    fn parses_negative_padding_gracefully() {
        // Grammar accepts negatives; the compiler is where semantic
        // rejection would live (a negative padding is an intent
        // error, not a syntax error).
        let src = r#"
visualization "n" {
    source d { query: "s" columns: [x: number] }
    marks { point { x: x } }
    style { padding: -4 }
}
"#;
        let viz = parse(src).expect("parse");
        assert_eq!(viz.style.unwrap().padding.unwrap().value, -4.0);
    }

    // ---------- Negative parses ----------

    #[test]
    fn rejects_missing_visualization_keyword() {
        // A file that doesn't start with the keyword hits the
        // identifier parser (`"` isn't an identifier start) — that's
        // the correct failure mode, but the message names the
        // character, not the keyword. A file whose first identifier
        // is wrong hits the keyword mismatch branch instead; test
        // that one for the "expected keyword" message.
        let err = parse(r#"foo "x" { }"#).expect_err("should fail");
        assert!(err.message.contains("visualization"), "{}", err.message);
    }

    #[test]
    fn rejects_unknown_top_level_block() {
        let err = parse(r#"visualization "x" { widgets { } }"#).expect_err("should fail");
        assert!(err.message.contains("unknown block"), "{}", err.message);
    }

    #[test]
    fn rejects_unknown_mark_type() {
        let err = parse(
            r#"visualization "x" {
                source d { query: "s" columns: [x: number] }
                marks { pie { x: x } }
            }"#,
        )
        .expect_err("should fail");
        assert!(err.message.contains("unknown mark"), "{}", err.message);
    }

    #[test]
    fn rejects_unknown_column_type() {
        let err = parse(
            r#"visualization "x" {
                source d { query: "s" columns: [x: fancy] }
                marks { point { x: x } }
            }"#,
        )
        .expect_err("should fail");
        assert!(err.message.contains("unknown column"), "{}", err.message);
    }

    #[test]
    fn rejects_unknown_interaction_event() {
        let err = parse(
            r#"visualization "x" {
                source d { query: "s" columns: [x: number] }
                marks { point { x: x } }
                interactions { longpress: emit-selection }
            }"#,
        )
        .expect_err("should fail");
        assert!(err.message.contains("interaction event"), "{}", err.message);
    }

    #[test]
    fn rejects_unknown_interaction_action() {
        let err = parse(
            r#"visualization "x" {
                source d { query: "s" columns: [x: number] }
                marks { point { x: x } }
                interactions { click: banish-mark }
            }"#,
        )
        .expect_err("should fail");
        assert!(
            err.message.contains("interaction action"),
            "{}",
            err.message
        );
    }

    #[test]
    fn rejects_duplicate_marks_block() {
        let err = parse(
            r#"visualization "x" {
                source d { query: "s" columns: [x: number] }
                marks { point { x: x } }
                marks { bar { x: x } }
            }"#,
        )
        .expect_err("should fail");
        assert!(err.message.contains("duplicate 'marks'"), "{}", err.message);
    }

    #[test]
    fn rejects_source_without_query() {
        let err = parse(
            r#"visualization "x" {
                source d { columns: [x: number] }
                marks { point { x: x } }
            }"#,
        )
        .expect_err("should fail");
        assert!(err.message.contains("'query'"), "{}", err.message);
    }

    #[test]
    fn rejects_source_without_columns() {
        let err = parse(
            r#"visualization "x" {
                source d { query: "s" }
                marks { point { x: x } }
            }"#,
        )
        .expect_err("should fail");
        assert!(err.message.contains("'columns'"), "{}", err.message);
    }

    #[test]
    fn rejects_trailing_content() {
        let err = parse(r#"visualization "x" { } trailing"#).expect_err("should fail");
        assert!(err.message.contains("trailing"), "{}", err.message);
    }

    #[test]
    fn rejects_unterminated_string() {
        let err = parse(
            r#"visualization "x" {
                source d { query: "unterminated
                columns: [x: number]
            }
            marks { point { x: x } }
        }"#,
        )
        .expect_err("should fail");
        assert!(err.message.contains("string"), "{}", err.message);
    }

    #[test]
    fn error_display_carries_line_and_column() {
        let src = "visualization \"x\" {\n  widgets { }\n}";
        let err = parse(src).expect_err("should fail");
        let msg = err.display(src);
        assert!(msg.contains("line 2"), "{msg}");
    }

    #[test]
    fn rejects_hex_literal_in_mark_binding() {
        // Chart-palette roles are the ONLY way to specify colours;
        // the grammar rejects raw hex.
        // The `#` starts a comment; the parser will fail because
        // after `fill:` there is no value (the rest of the line is
        // eaten as a comment, then the parser hits the closing brace
        // where a mark value should be).
        let err = parse(
            r#"visualization "x" {
                source d { query: "s" columns: [x: number] }
                marks { bar { x: x, fill: #ff0000 } }
            }"#,
        )
        .expect_err("should fail");
        // The identifier parser rejects `#` as the start of an
        // identifier — either "expected identifier" (if # is treated
        // as a value) or a mismatch on the closing brace.
        assert!(
            !err.message.is_empty(),
            "expected any parse error for hex literal, got empty"
        );
    }
}
