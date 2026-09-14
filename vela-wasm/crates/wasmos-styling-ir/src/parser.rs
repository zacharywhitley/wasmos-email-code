// Hand-written recursive-descent parser for the styling IR grammar.
//
// Grammar reference: `docs/styling-ir/grammar.md`.
//
// Design decisions this parser resolves (each `TBD` in the grammar
// spec is patched in the same commit as this file lands):
//
//   - TBD-1 (file organisation): both style and theme blocks live in
//     the same file syntactically. Convention is `.style` for style
//     bundles and `.theme` for theme bundles; the parser accepts
//     either shape in any file. Filename discrimination is a consumer
//     concern.
//   - TBD-3 (multi-variant selectors): Phase 1 requires only
//     `variant=<value>` singleton clauses. Multi-clause selectors are
//     rejected with a parse error naming TBD-3.
//   - TBD-4 (newline significance): one declaration per line. The
//     parser is newline-terminated inside blocks; a stray token on a
//     line after a complete declaration is an error.
//   - TBD-5 (axis-name extensibility): the axis set is closed to the
//     eight core axes. Unknown axis names are parse errors.
//   - TBD-6 (backend-name closed set): the parser accepts any
//     identifier as a backend name (the compiler / CSS backend
//     enforces the closed set — this keeps the parser useful to
//     future backend authors who want to sniff-test extension blocks).
//   - TBD-7 (raw-value terminator): extension values consume the rest
//     of the current line, verbatim.

use crate::ast::{
    AdapterBlock, AxisName, ExtensionBlock, ExtensionDecl, HeaderDecl, MapBlock, MapDecl, Span,
    StateBlock, StateDecl, StateName, StyleBlock, ThemeBlock, TokenDecl, TopItem, VariantClause,
};

/// A parse error with a span pointing into the source.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

impl ParseError {
    /// Render a human-readable diagnostic against the original source,
    /// with line + column derived from the span.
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

/// Parse a full source file into a list of top-level items.
///
/// The grammar allows any mix of `style`, `theme`, and `adapter`
/// blocks. Comments (`# ...` to end of line) are ignored.
pub fn parse(source: &str) -> Result<Vec<TopItem>, ParseError> {
    let mut p = Parser::new(source);
    let mut items = Vec::new();
    p.skip_whitespace_and_comments();
    while !p.eof() {
        let item = p.parse_top_item()?;
        items.push(item);
        p.skip_whitespace_and_comments();
    }
    Ok(items)
}

/// Convenience: parse a file that contains exactly one theme block.
pub fn parse_theme(source: &str) -> Result<ThemeBlock, ParseError> {
    let items = parse(source)?;
    let mut theme = None;
    for it in items {
        if let TopItem::Theme(t) = it {
            if theme.is_some() {
                return Err(ParseError {
                    message: "multiple theme blocks in a file passed to parse_theme".into(),
                    span: t.span,
                });
            }
            theme = Some(t);
        }
    }
    theme.ok_or_else(|| ParseError {
        message: "no theme block found".into(),
        span: Span::default(),
    })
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

    /// Skip spaces and tabs. Newlines and comments are NOT skipped by
    /// this helper — a `#` may legitimately begin a colour hex (e.g.
    /// `= #2563eb`), so comment handling is deferred to the callers
    /// that know they're at a declaration boundary.
    fn skip_horizontal_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
    }

    /// Skip spaces, tabs, newlines, and comments — used between
    /// top-level items and header declarations.
    fn skip_whitespace_and_comments(&mut self) {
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

    fn expect(&mut self, ch: char, what: &str) -> Result<(), ParseError> {
        match self.peek() {
            Some(c) if c == ch => {
                self.bump();
                Ok(())
            }
            _ => Err(self.err(format!("expected '{ch}' ({what})"))),
        }
    }

    fn err(&self, msg: impl Into<String>) -> ParseError {
        ParseError {
            message: msg.into(),
            span: Span::new(self.pos, (self.pos + 1).min(self.src.len().max(self.pos + 1))),
        }
    }

    /// Consume an identifier per `<identifier> ::= [a-zA-Z] [a-zA-Z0-9_-]*`.
    fn parse_identifier(&mut self) -> Result<(String, Span), ParseError> {
        self.skip_horizontal_ws();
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

    /// Consume a dotted identifier: `<ident>[.<ident>]*`.
    fn parse_dotted_identifier(&mut self) -> Result<(String, Span), ParseError> {
        let (first, span) = self.parse_identifier()?;
        let mut out = first;
        let mut end = span.end;
        while self.peek() == Some('.') {
            self.bump();
            let (next, ns) = self.parse_identifier()?;
            out.push('.');
            out.push_str(&next);
            end = ns.end;
        }
        Ok((out, Span::new(span.start, end)))
    }

    fn parse_top_item(&mut self) -> Result<TopItem, ParseError> {
        self.skip_whitespace_and_comments();
        let (kw, _) = self.parse_identifier()?;
        match kw.as_str() {
            "style" => Ok(TopItem::Style(self.parse_style_block()?)),
            "theme" => Ok(TopItem::Theme(self.parse_theme_block()?)),
            "adapter" => Ok(TopItem::Adapter(self.parse_adapter_block()?)),
            other => Err(self.err(format!(
                "expected top-level keyword (style / theme / adapter), got '{other}'"
            ))),
        }
    }

    fn parse_style_block(&mut self) -> Result<StyleBlock, ParseError> {
        let block_start = self.pos;
        self.skip_horizontal_ws();

        // Selector: <component>.<part>[<variant-clause>]
        let (component_name, component_name_span) = self.parse_dotted_identifier()?;
        // The selector allows one dot to separate part; we split.
        // Grammar: `<component-name> "." <part-name>`. We accept
        // exactly one split; anything more is a syntax error.
        let (component, part) = split_first_dot(&component_name).ok_or_else(|| ParseError {
            message: "style selector must be '<component>.<part>'".into(),
            span: component_name_span,
        })?;

        // Restore the true spans for the component / part halves.
        let comp_span = Span::new(
            component_name_span.start,
            component_name_span.start + component.len(),
        );
        let part_span = Span::new(comp_span.end + 1, component_name_span.end);

        let variant = if self.peek() == Some('[') {
            Some(self.parse_variant_clause()?)
        } else {
            None
        };

        self.skip_horizontal_ws();
        self.expect('{', "opening style block")?;
        self.skip_whitespace_and_comments();

        let mut sb = StyleBlock {
            span: Span::new(block_start, block_start), // patched at close
            component_name: component.to_string(),
            component_name_span: comp_span,
            part_name: part.to_string(),
            part_name_span: part_span,
            variant,
            role: None,
            shape: None,
            density: None,
            typography: None,
            motion: None,
            states: Vec::new(),
            extensions: Vec::new(),
        };

        while self.peek().is_some() && self.peek() != Some('}') {
            let (kw, kw_span) = self.parse_identifier()?;
            match kw.as_str() {
                "component" => {
                    // Parse but discard (validated as equal to the
                    // selector's component in the compiler).
                    let (_v, _s) = self.parse_dotted_identifier()?;
                    self.expect_line_end()?;
                }
                "part" => {
                    let (_v, _s) = self.parse_dotted_identifier()?;
                    self.expect_line_end()?;
                }
                "role" => {
                    sb.role = Some(self.finish_header_decl("role", kw_span)?);
                }
                "shape" => {
                    sb.shape = Some(self.finish_header_decl("shape", kw_span)?);
                }
                "density" => {
                    sb.density = Some(self.finish_header_decl("density", kw_span)?);
                }
                "typography" => {
                    sb.typography = Some(self.finish_header_decl("typography", kw_span)?);
                }
                "motion" => {
                    sb.motion = Some(self.finish_header_decl("motion", kw_span)?);
                }
                "state" => {
                    sb.states.push(self.parse_state_block(kw_span)?);
                }
                "extension" => {
                    sb.extensions.push(self.parse_extension_block(kw_span)?);
                }
                other => {
                    return Err(ParseError {
                        message: format!("unknown style-block declaration: '{other}'"),
                        span: kw_span,
                    });
                }
            }
            self.skip_whitespace_and_comments();
        }
        self.expect('}', "closing style block")?;
        sb.span = Span::new(block_start, self.pos);
        Ok(sb)
    }

    fn finish_header_decl(
        &mut self,
        keyword: &str,
        kw_span: Span,
    ) -> Result<HeaderDecl, ParseError> {
        let (value, value_span) = self.parse_dotted_identifier()?;
        self.expect_line_end()?;
        Ok(HeaderDecl {
            span: Span::new(kw_span.start, value_span.end),
            keyword: keyword.to_string(),
            value,
            value_span,
        })
    }

    fn parse_variant_clause(&mut self) -> Result<VariantClause, ParseError> {
        let start = self.pos;
        self.expect('[', "variant clause")?;
        self.skip_horizontal_ws();
        let (attr, _s) = self.parse_identifier()?;
        self.skip_horizontal_ws();
        self.expect('=', "variant clause '='")?;
        self.skip_horizontal_ws();
        let (value, _vs) = self.parse_identifier()?;
        self.skip_horizontal_ws();
        // Grammar TBD-3: reject comma-separated variant clauses in
        // Phase 1. Fail loudly rather than silently accepting one and
        // dropping the rest.
        if self.peek() == Some(',') {
            return Err(self.err(
                "multi-variant selectors not supported in Phase 1 (grammar TBD-3)",
            ));
        }
        self.expect(']', "variant clause")?;
        Ok(VariantClause {
            span: Span::new(start, self.pos),
            attr,
            value,
        })
    }

    fn parse_state_block(&mut self, kw_span: Span) -> Result<StateBlock, ParseError> {
        let (name_str, name_span) = self.parse_identifier()?;
        let name = StateName::from_str(&name_str).ok_or_else(|| ParseError {
            message: format!(
                "unknown state '{name_str}'; expected one of default/hover/active/focus/focus-visible/disabled/selected/invalid/loading/dragging"
            ),
            span: name_span,
        })?;
        self.skip_horizontal_ws();
        self.expect('{', "state block")?;
        self.skip_whitespace_and_comments();
        let mut decls = Vec::new();
        while self.peek().is_some() && self.peek() != Some('}') {
            let (axis_str, axis_span) = self.parse_identifier()?;
            let axis = AxisName::from_str(&axis_str).ok_or_else(|| ParseError {
                message: format!(
                    "unknown axis '{axis_str}'; expected one of surface/content/border/focus/elevation/opacity/motion/interaction"
                ),
                span: axis_span,
            })?;
            let (value, value_span) = self.parse_dotted_identifier()?;
            self.expect_line_end()?;
            decls.push(StateDecl {
                span: Span::new(axis_span.start, value_span.end),
                axis,
                axis_span,
                value,
                value_span,
            });
            self.skip_whitespace_and_comments();
        }
        self.expect('}', "closing state block")?;
        Ok(StateBlock {
            span: Span::new(kw_span.start, self.pos),
            name,
            name_span,
            decls,
        })
    }

    fn parse_extension_block(&mut self, kw_span: Span) -> Result<ExtensionBlock, ParseError> {
        let (backend, backend_span) = self.parse_identifier()?;
        self.skip_horizontal_ws();
        self.expect('{', "extension block")?;
        self.skip_whitespace_and_comments();
        let mut decls = Vec::new();
        while self.peek().is_some() && self.peek() != Some('}') {
            let (key, key_span) = self.parse_dotted_identifier()?;
            // Extension keys may be multi-token; grammar TBD-7
            // resolution: the KEY is the first identifier (possibly
            // dotted); the VALUE is the rest of the line, verbatim,
            // stripped of trailing whitespace.
            self.skip_horizontal_ws();
            let raw_start = self.pos;
            while let Some(ch) = self.peek() {
                if ch == '\n' {
                    break;
                }
                self.bump();
            }
            let raw_end = self.pos;
            let raw = self.src[raw_start..raw_end].trim().to_string();
            self.skip_whitespace_and_comments();
            decls.push(ExtensionDecl {
                span: Span::new(key_span.start, raw_end),
                key,
                key_span,
                raw_value: raw,
                raw_value_span: Span::new(raw_start, raw_end),
            });
        }
        self.expect('}', "closing extension block")?;
        Ok(ExtensionBlock {
            span: Span::new(kw_span.start, self.pos),
            backend,
            backend_span,
            decls,
        })
    }

    fn parse_theme_block(&mut self) -> Result<ThemeBlock, ParseError> {
        let block_start = self.pos - "theme".len(); // approximate; keyword already consumed
        let (name, name_span) = self.parse_identifier()?;
        self.skip_horizontal_ws();
        self.expect('{', "theme block")?;
        self.skip_whitespace_and_comments();
        let mut tokens = Vec::new();
        while self.peek().is_some() && self.peek() != Some('}') {
            let (name, name_span) = self.parse_dotted_identifier()?;
            self.skip_horizontal_ws();
            self.expect('=', "theme token declaration")?;
            self.skip_horizontal_ws();
            let raw_start = self.pos;
            while let Some(ch) = self.peek() {
                if ch == '\n' {
                    break;
                }
                self.bump();
            }
            let raw_end = self.pos;
            // Trim trailing comments and whitespace.
            let raw_line = &self.src[raw_start..raw_end];
            let stripped = strip_trailing_comment(raw_line).trim().to_string();
            self.skip_whitespace_and_comments();
            tokens.push(TokenDecl {
                span: Span::new(name_span.start, raw_end),
                name,
                name_span,
                raw_value: stripped,
                raw_value_span: Span::new(raw_start, raw_end),
            });
        }
        self.expect('}', "closing theme block")?;
        Ok(ThemeBlock {
            span: Span::new(block_start, self.pos),
            name,
            name_span,
            tokens,
        })
    }

    fn parse_adapter_block(&mut self) -> Result<AdapterBlock, ParseError> {
        let block_start = self.pos - "adapter".len();
        let (name, name_span) = self.parse_identifier()?;
        self.skip_horizontal_ws();
        self.expect('{', "adapter block")?;
        self.skip_whitespace_and_comments();
        let mut maps = Vec::new();
        while self.peek().is_some() && self.peek() != Some('}') {
            let (kw, kw_span) = self.parse_identifier()?;
            if kw != "map" {
                return Err(ParseError {
                    message: format!("expected 'map' inside adapter block, got '{kw}'"),
                    span: kw_span,
                });
            }
            let (foreign_tag, ft_span) = self.parse_identifier()?;
            self.skip_horizontal_ws();
            self.expect('{', "map block")?;
            self.skip_whitespace_and_comments();
            let mut decls = Vec::new();
            while self.peek().is_some() && self.peek() != Some('}') {
                let decl_start = self.pos;
                // "part::<name>"
                let (prefix, _p_span) = self.parse_identifier()?;
                if prefix != "part" {
                    return Err(ParseError {
                        message: format!("expected 'part::<name>', got '{prefix}'"),
                        span: Span::new(decl_start, self.pos),
                    });
                }
                self.expect(':', "'::' in part reference")?;
                self.expect(':', "'::' in part reference")?;
                let (foreign_part, _fp_span) = self.parse_identifier()?;
                self.skip_horizontal_ws();
                self.expect('-', "'->' in map decl")?;
                self.expect('>', "'->' in map decl")?;
                self.skip_horizontal_ws();
                let (vela, _vs) = self.parse_dotted_identifier()?;
                let (vela_component, vela_part) =
                    split_first_dot(&vela).ok_or_else(|| ParseError {
                        message: "map target must be '<component>.<part>'".into(),
                        span: Span::new(decl_start, self.pos),
                    })?;
                self.expect_line_end()?;
                decls.push(MapDecl {
                    span: Span::new(decl_start, self.pos),
                    foreign_part,
                    vela_component: vela_component.to_string(),
                    vela_part: vela_part.to_string(),
                });
                self.skip_whitespace_and_comments();
            }
            self.expect('}', "closing map block")?;
            maps.push(MapBlock {
                span: Span::new(kw_span.start, self.pos),
                foreign_tag,
                foreign_tag_span: ft_span,
                decls,
            });
            self.skip_whitespace_and_comments();
        }
        self.expect('}', "closing adapter block")?;
        Ok(AdapterBlock {
            span: Span::new(block_start, self.pos),
            name,
            name_span,
            maps,
        })
    }

    /// After a declaration, require the current line to end (newline
    /// or end-of-file; horizontal whitespace and inline comments are
    /// allowed).
    fn expect_line_end(&mut self) -> Result<(), ParseError> {
        self.skip_horizontal_ws();
        match self.peek() {
            None => Ok(()),
            Some('\n') => {
                self.bump();
                Ok(())
            }
            Some('#') => {
                // Comment eats through the newline.
                while let Some(ch) = self.peek() {
                    self.bump();
                    if ch == '\n' {
                        break;
                    }
                }
                Ok(())
            }
            Some(other) => Err(self.err(format!(
                "expected end of line after declaration, got '{other}' (grammar TBD-4: one declaration per line)"
            ))),
        }
    }
}

fn split_first_dot(s: &str) -> Option<(&str, &str)> {
    let idx = s.find('.')?;
    Some((&s[..idx], &s[idx + 1..]))
}

fn strip_trailing_comment(line: &str) -> &str {
    // Only strip `#` comments that are preceded by whitespace so
    // colour values like `#2563eb` (which START with `#`) survive.
    // The value line has already been horizontally-trimmed up to the
    // first non-whitespace byte, so a leading `#` is always a colour
    // hex and never a comment.
    let bytes = line.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'#' && bytes[i - 1].is_ascii_whitespace() {
            return &line[..i];
        }
        i += 1;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_paper_compile_button_source() {
        let src = r#"
style vela-button.root[variant=primary] {
  component vela-button
  part root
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
"#;
        let items = parse(src).expect("parse");
        assert_eq!(items.len(), 1);
        match &items[0] {
            TopItem::Style(sb) => {
                assert_eq!(sb.component_name, "vela-button");
                assert_eq!(sb.part_name, "root");
                assert_eq!(sb.variant.as_ref().unwrap().attr, "variant");
                assert_eq!(sb.variant.as_ref().unwrap().value, "primary");
                assert_eq!(sb.role.as_ref().unwrap().value, "action.primary");
                assert_eq!(sb.shape.as_ref().unwrap().value, "control");
                assert_eq!(sb.typography.as_ref().unwrap().value, "body.m");
                assert_eq!(sb.states.len(), 4);
                let names: Vec<_> = sb.states.iter().map(|s| s.name).collect();
                assert!(names.contains(&StateName::Default));
                assert!(names.contains(&StateName::Hover));
                assert!(names.contains(&StateName::FocusVisible));
                assert!(names.contains(&StateName::Disabled));
            }
            _ => panic!("expected style block"),
        }
    }

    #[test]
    fn parses_the_seed_light_theme() {
        let src = r#"
theme light {
  color.accent          = #2563eb
  color.accent-hover    = #1d4ed8    # derived
  color.on-accent       = #ffffff
  radius.control        = 6px
  opacity.disabled      = 0.5
  focus.strong.width    = 3px
  typography.body.m.family = system-ui, sans-serif
  motion.standard.duration = 120ms
}
"#;
        let theme = parse_theme(src).expect("theme");
        assert_eq!(theme.name, "light");
        assert_eq!(theme.tokens.len(), 8);
        let by_name: std::collections::HashMap<_, _> = theme
            .tokens
            .iter()
            .map(|t| (t.name.clone(), t.raw_value.clone()))
            .collect();
        assert_eq!(by_name["color.accent"], "#2563eb");
        // Inline comment stripped.
        assert_eq!(by_name["color.accent-hover"], "#1d4ed8");
        assert_eq!(by_name["radius.control"], "6px");
        assert_eq!(by_name["opacity.disabled"], "0.5");
        assert_eq!(
            by_name["typography.body.m.family"],
            "system-ui, sans-serif"
        );
    }

    #[test]
    fn rejects_unknown_state_name() {
        let src = r#"
style vela-button.root {
  role action.primary
  state whatever { surface accent }
}
"#;
        let err = parse(src).expect_err("should fail");
        assert!(err.message.contains("unknown state"), "{}", err.message);
    }

    #[test]
    fn rejects_unknown_axis_name() {
        let src = r#"
style vela-button.root {
  role action.primary
  state default { padding m }
}
"#;
        let err = parse(src).expect_err("should fail");
        assert!(err.message.contains("unknown axis"), "{}", err.message);
    }

    #[test]
    fn rejects_multi_variant_selector() {
        let src = r#"
style vela-button.root[variant=primary,size=large] {
  role action.primary
}
"#;
        let err = parse(src).expect_err("should fail");
        assert!(err.message.contains("TBD-3"), "{}", err.message);
    }

    #[test]
    fn error_message_includes_line_and_column() {
        let src = "style vela-button.root {\n  role action.primary\n  state ??? { }\n}\n";
        let err = parse(src).expect_err("should fail");
        let rendered = err.display(src);
        assert!(rendered.contains("line 3"), "{rendered}");
    }

    #[test]
    fn parses_adapter_block() {
        let src = r#"
adapter shoelace {
  map sl-button {
    part::base -> button.root
    part::label -> button.label
  }
}
"#;
        let items = parse(src).expect("parse");
        match &items[0] {
            TopItem::Adapter(ab) => {
                assert_eq!(ab.name, "shoelace");
                assert_eq!(ab.maps.len(), 1);
                assert_eq!(ab.maps[0].decls.len(), 2);
                assert_eq!(ab.maps[0].decls[0].foreign_part, "base");
                assert_eq!(ab.maps[0].decls[0].vela_component, "button");
                assert_eq!(ab.maps[0].decls[0].vela_part, "root");
            }
            _ => panic!("expected adapter"),
        }
    }

    #[test]
    fn parses_extension_block() {
        let src = r#"
style vela-dialog.surface {
  role surface.overlay
  state default {
    surface overlay
    elevation modal
  }
  extension web {
    css-property backdrop-filter blur(12px)
    css-property will-change transform
  }
}
"#;
        let items = parse(src).expect("parse");
        match &items[0] {
            TopItem::Style(sb) => {
                assert_eq!(sb.extensions.len(), 1);
                let ext = &sb.extensions[0];
                assert_eq!(ext.backend, "web");
                assert_eq!(ext.decls.len(), 2);
                assert_eq!(ext.decls[0].key, "css-property");
                assert!(ext.decls[0].raw_value.contains("backdrop-filter"));
                assert!(ext.decls[0].raw_value.contains("blur(12px)"));
            }
            _ => panic!("expected style"),
        }
    }
}
