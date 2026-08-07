//! Hand-rolled recursive-descent parser for the Vela policy DSL.
//!
//! No `nom`, no `pest`. The grammar is small — see the module doc on
//! [`crate::lib`] — and hand-rolling keeps error messages under our
//! control (line + column + a short diagnostic).
//!
//! The two-pass shape (lex → parse) is deliberate:
//! - The lexer produces a `Vec<TokenWithSpan>`; the parser walks it via
//!   a peek-then-consume cursor. This mirrors what a proc-macro
//!   Rust-parser reader would do and keeps the parse code free of
//!   character-level bookkeeping.
//! - Errors carry the [`Position`] of the offending token, not just a
//!   byte offset — line + column read directly in a stderr message and
//!   are what an editor extension would render.

use std::sync::Arc;

use crate::ast::{
    CompareOp, Effect, Expr, Facet, Literal, LogicalOp, Policy, Rule,
};

// ---------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------

/// Parse a policy source string into an [`ast::Policy`].
pub fn parse(src: &str) -> Result<Policy, ParseError> {
    let tokens = lex(src)?;
    let mut p = Parser::new(&tokens);
    let policy = p.parse_policy()?;
    // Enforce single-policy-per-file for now — the grammar could be
    // extended to allow multiple, but D-017 explicitly scopes to one.
    if !p.is_at_end() {
        return Err(ParseError::new(
            p.peek_position(),
            "expected end of file after policy body",
        ));
    }
    Ok(policy)
}

// ---------------------------------------------------------------------
// Position + error
// ---------------------------------------------------------------------

/// A line + column pointer into policy source. Both are 1-based —
/// what a human reader / editor expects, not what a byte-offset debugger
/// prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

impl Position {
    #[must_use]
    pub fn new(line: u32, column: u32) -> Self {
        Self { line, column }
    }
}

impl std::fmt::Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}

/// Parse or lex error. Carries the position of the offending token so
/// editor tooling can render a squiggle at the right span.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("policy parse error at {position}: {message}")]
pub struct ParseError {
    pub position: Position,
    pub message: String,
}

impl ParseError {
    pub fn new(position: Position, message: impl Into<String>) -> Self {
        Self {
            position,
            message: message.into(),
        }
    }
}

// ---------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    // Keywords
    Policy,
    Allow,
    Deny,
    If,
    On,
    And,
    Or,
    Not,
    True,
    False,
    // Punctuation
    LBrace,
    RBrace,
    LParen,
    RParen,
    Dot,
    Comma,
    EqEq,
    BangEq,
    Star,
    // Literals + identifiers
    Ident(Arc<str>),
    Str(Arc<str>),
    Num(f64),
}

impl Token {
    fn describe(&self) -> String {
        match self {
            Token::Policy => "keyword `policy`".into(),
            Token::Allow => "keyword `allow`".into(),
            Token::Deny => "keyword `deny`".into(),
            Token::If => "keyword `if`".into(),
            Token::On => "keyword `on`".into(),
            Token::And => "keyword `and`".into(),
            Token::Or => "keyword `or`".into(),
            Token::Not => "keyword `not`".into(),
            Token::True => "literal `true`".into(),
            Token::False => "literal `false`".into(),
            Token::LBrace => "`{`".into(),
            Token::RBrace => "`}`".into(),
            Token::LParen => "`(`".into(),
            Token::RParen => "`)`".into(),
            Token::Dot => "`.`".into(),
            Token::Comma => "`,`".into(),
            Token::EqEq => "`==`".into(),
            Token::BangEq => "`!=`".into(),
            Token::Star => "`*`".into(),
            Token::Ident(s) => format!("identifier `{s}`"),
            Token::Str(_) => "string literal".into(),
            Token::Num(_) => "numeric literal".into(),
        }
    }
}

#[derive(Debug, Clone)]
struct TokenWithSpan {
    token: Token,
    position: Position,
}

fn lex(src: &str) -> Result<Vec<TokenWithSpan>, ParseError> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut line: u32 = 1;
    let mut col: u32 = 1;

    // Local helper: advance one byte, updating line/col.
    fn bump(bytes: &[u8], i: &mut usize, line: &mut u32, col: &mut u32) {
        if bytes[*i] == b'\n' {
            *line += 1;
            *col = 1;
        } else {
            *col += 1;
        }
        *i += 1;
    }

    while i < bytes.len() {
        let start_line = line;
        let start_col = col;
        let c = bytes[i];

        // Whitespace
        if c.is_ascii_whitespace() {
            bump(bytes, &mut i, &mut line, &mut col);
            continue;
        }

        // Comment — `#` to end of line
        if c == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                bump(bytes, &mut i, &mut line, &mut col);
            }
            continue;
        }

        // Punctuation
        let single: Option<Token> = match c {
            b'{' => Some(Token::LBrace),
            b'}' => Some(Token::RBrace),
            b'(' => Some(Token::LParen),
            b')' => Some(Token::RParen),
            b'.' => Some(Token::Dot),
            b',' => Some(Token::Comma),
            b'*' => Some(Token::Star),
            _ => None,
        };
        if let Some(tok) = single {
            out.push(TokenWithSpan {
                token: tok,
                position: Position::new(start_line, start_col),
            });
            bump(bytes, &mut i, &mut line, &mut col);
            continue;
        }

        // `==` and `!=`
        if c == b'=' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                out.push(TokenWithSpan {
                    token: Token::EqEq,
                    position: Position::new(start_line, start_col),
                });
                bump(bytes, &mut i, &mut line, &mut col);
                bump(bytes, &mut i, &mut line, &mut col);
                continue;
            }
            return Err(ParseError::new(
                Position::new(start_line, start_col),
                "unexpected `=` (did you mean `==`?)",
            ));
        }
        if c == b'!' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                out.push(TokenWithSpan {
                    token: Token::BangEq,
                    position: Position::new(start_line, start_col),
                });
                bump(bytes, &mut i, &mut line, &mut col);
                bump(bytes, &mut i, &mut line, &mut col);
                continue;
            }
            return Err(ParseError::new(
                Position::new(start_line, start_col),
                "unexpected `!` (did you mean `!=`?)",
            ));
        }

        // String literal
        if c == b'"' {
            // consume opening quote
            bump(bytes, &mut i, &mut line, &mut col);
            let mut s = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let ch = bytes[i];
                if ch == b'"' {
                    bump(bytes, &mut i, &mut line, &mut col);
                    closed = true;
                    break;
                }
                if ch == b'\\' {
                    // escape
                    bump(bytes, &mut i, &mut line, &mut col);
                    if i >= bytes.len() {
                        break;
                    }
                    let esc = bytes[i];
                    match esc {
                        b'n' => s.push('\n'),
                        b't' => s.push('\t'),
                        b'"' => s.push('"'),
                        b'\\' => s.push('\\'),
                        other => {
                            return Err(ParseError::new(
                                Position::new(line, col),
                                format!("unknown escape `\\{}`", other as char),
                            ));
                        }
                    }
                    bump(bytes, &mut i, &mut line, &mut col);
                    continue;
                }
                if ch == b'\n' {
                    return Err(ParseError::new(
                        Position::new(start_line, start_col),
                        "unterminated string literal (newline before closing `\"`)",
                    ));
                }
                s.push(ch as char);
                bump(bytes, &mut i, &mut line, &mut col);
            }
            if !closed {
                return Err(ParseError::new(
                    Position::new(start_line, start_col),
                    "unterminated string literal (end of file before closing `\"`)",
                ));
            }
            out.push(TokenWithSpan {
                token: Token::Str(Arc::from(s)),
                position: Position::new(start_line, start_col),
            });
            continue;
        }

        // Numeric literal — integers or `<int>.<int>` decimals.
        if c.is_ascii_digit() {
            let mut end = i + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end < bytes.len()
                && bytes[end] == b'.'
                && end + 1 < bytes.len()
                && bytes[end + 1].is_ascii_digit()
            {
                end += 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
            }
            let raw = &src[i..end];
            let n: f64 = raw.parse().map_err(|_| {
                ParseError::new(
                    Position::new(start_line, start_col),
                    format!("could not parse numeric literal `{raw}`"),
                )
            })?;
            for _ in i..end {
                bump(bytes, &mut i, &mut line, &mut col);
            }
            out.push(TokenWithSpan {
                token: Token::Num(n),
                position: Position::new(start_line, start_col),
            });
            continue;
        }

        // Identifier / keyword — leading `[A-Za-z_]`, tail
        // `[A-Za-z0-9_]`.
        if c.is_ascii_alphabetic() || c == b'_' {
            let mut end = i + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
            {
                end += 1;
            }
            let word = &src[i..end];
            let tok = match word {
                "policy" => Token::Policy,
                "allow" => Token::Allow,
                "deny" => Token::Deny,
                "if" => Token::If,
                "on" => Token::On,
                "and" => Token::And,
                "or" => Token::Or,
                "not" => Token::Not,
                "true" => Token::True,
                "false" => Token::False,
                other => Token::Ident(Arc::from(other)),
            };
            for _ in i..end {
                bump(bytes, &mut i, &mut line, &mut col);
            }
            out.push(TokenWithSpan {
                token: tok,
                position: Position::new(start_line, start_col),
            });
            continue;
        }

        return Err(ParseError::new(
            Position::new(start_line, start_col),
            format!("unexpected character `{}` (0x{:02x})", c as char, c),
        ));
    }

    Ok(out)
}

// ---------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------

struct Parser<'a> {
    tokens: &'a [TokenWithSpan],
    cursor: usize,
    /// The position AT the end of the last real token — used when
    /// reporting "expected X after Y" errors past end-of-file.
    eof_position: Position,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [TokenWithSpan]) -> Self {
        let eof_position = tokens
            .last()
            .map_or(Position::new(1, 1), |t| t.position);
        Self {
            tokens,
            cursor: 0,
            eof_position,
        }
    }

    fn is_at_end(&self) -> bool {
        self.cursor >= self.tokens.len()
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.cursor).map(|t| &t.token)
    }

    fn peek_position(&self) -> Position {
        self.tokens
            .get(self.cursor)
            .map_or(self.eof_position, |t| t.position)
    }

    fn advance(&mut self) -> Option<&'a TokenWithSpan> {
        let out = self.tokens.get(self.cursor);
        if out.is_some() {
            self.cursor += 1;
        }
        out
    }

    fn expect(&mut self, want: &Token, ctx: &str) -> Result<&'a TokenWithSpan, ParseError> {
        let pos = self.peek_position();
        let Some(t) = self.tokens.get(self.cursor) else {
            return Err(ParseError::new(
                pos,
                format!("expected {} but reached end of file", want.describe()),
            ));
        };
        if std::mem::discriminant(&t.token) == std::mem::discriminant(want) {
            self.cursor += 1;
            Ok(t)
        } else {
            Err(ParseError::new(
                t.position,
                format!(
                    "expected {} in {ctx}, found {}",
                    want.describe(),
                    t.token.describe()
                ),
            ))
        }
    }

    // -----------------------------------------------------------------
    // Grammar productions
    // -----------------------------------------------------------------

    fn parse_policy(&mut self) -> Result<Policy, ParseError> {
        self.expect(&Token::Policy, "policy header")?;
        // policy name (string literal)
        let name = self.expect_string_literal("policy name")?;
        self.expect(&Token::LBrace, "policy body")?;
        let mut rules = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            rules.push(self.parse_rule()?);
        }
        self.expect(&Token::RBrace, "policy body closing brace")?;
        Ok(Policy { name, rules })
    }

    fn expect_string_literal(&mut self, ctx: &str) -> Result<Arc<str>, ParseError> {
        let pos = self.peek_position();
        let Some(t) = self.tokens.get(self.cursor) else {
            return Err(ParseError::new(
                pos,
                format!("expected string literal for {ctx} but reached end of file"),
            ));
        };
        if let Token::Str(s) = &t.token {
            let s = s.clone();
            self.cursor += 1;
            Ok(s)
        } else {
            Err(ParseError::new(
                t.position,
                format!(
                    "expected string literal for {ctx}, found {}",
                    t.token.describe()
                ),
            ))
        }
    }

    fn expect_ident(&mut self, ctx: &str) -> Result<Arc<str>, ParseError> {
        let pos = self.peek_position();
        let Some(t) = self.tokens.get(self.cursor) else {
            return Err(ParseError::new(
                pos,
                format!("expected identifier for {ctx} but reached end of file"),
            ));
        };
        if let Token::Ident(s) = &t.token {
            let s = s.clone();
            self.cursor += 1;
            Ok(s)
        } else {
            Err(ParseError::new(
                t.position,
                format!(
                    "expected identifier for {ctx}, found {}",
                    t.token.describe()
                ),
            ))
        }
    }

    fn parse_rule(&mut self) -> Result<Rule, ParseError> {
        // effect
        let effect_pos = self.peek_position();
        let effect = match self.peek() {
            Some(Token::Allow) => {
                self.advance();
                Effect::Allow
            }
            Some(Token::Deny) => {
                self.advance();
                Effect::Deny
            }
            Some(other) => {
                return Err(ParseError::new(
                    effect_pos,
                    format!(
                        "expected `allow` or `deny` at start of rule, found {}",
                        other.describe()
                    ),
                ));
            }
            None => {
                return Err(ParseError::new(
                    effect_pos,
                    "expected `allow` or `deny` at start of rule but reached end of file",
                ));
            }
        };

        // action_spec: (IDENT | '*') '.' IDENT '(' IDENT ')'
        let action_pos = self.peek_position();
        let action_namespace: Option<Arc<str>> = match self.peek() {
            Some(Token::Star) => {
                self.advance();
                None
            }
            Some(Token::Ident(_)) => Some(self.expect_ident("action namespace")?),
            Some(other) => {
                return Err(ParseError::new(
                    action_pos,
                    format!(
                        "expected action namespace (identifier or `*`), found {}",
                        other.describe()
                    ),
                ));
            }
            None => {
                return Err(ParseError::new(
                    action_pos,
                    "expected action namespace but reached end of file",
                ));
            }
        };
        self.expect(&Token::Dot, "action spec (expected `.` after namespace)")?;
        let action_operation = self.expect_ident("action operation")?;
        self.expect(&Token::LParen, "action spec (expected `(` after operation)")?;
        let resource_var = self.expect_ident("resource variable")?;
        self.expect(&Token::RParen, "action spec (expected `)` after resource variable)")?;

        // Optional `if <expr>` and/or `on <expr>`. `on` is documented
        // as "extra scope narrower" — semantically equivalent to `if`
        // per the D-017 grammar. When both are present we AND them; the
        // stylistic distinction survives in the source but the AST
        // collapses them.
        let mut condition: Option<Expr> = None;
        loop {
            match self.peek() {
                Some(Token::If) => {
                    self.advance();
                    let e = self.parse_expr()?;
                    condition = Some(match condition {
                        None => e,
                        Some(prev) => Expr::Logical {
                            op: LogicalOp::And,
                            lhs: Box::new(prev),
                            rhs: Box::new(e),
                        },
                    });
                }
                Some(Token::On) => {
                    self.advance();
                    let e = self.parse_expr()?;
                    condition = Some(match condition {
                        None => e,
                        Some(prev) => Expr::Logical {
                            op: LogicalOp::And,
                            lhs: Box::new(prev),
                            rhs: Box::new(e),
                        },
                    });
                }
                _ => break,
            }
        }

        Ok(Rule {
            effect,
            action_namespace,
            action_operation,
            resource_var,
            condition,
        })
    }

    // Precedence: or < and < not < comparison < primary.

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.advance();
            let rhs = self.parse_and()?;
            lhs = Expr::Logical {
                op: LogicalOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_not()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.advance();
            let rhs = self.parse_not()?;
            lhs = Expr::Logical {
                op: LogicalOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<Expr, ParseError> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.advance();
            let inner = self.parse_not()?;
            return Ok(Expr::Not {
                inner: Box::new(inner),
            });
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<Expr, ParseError> {
        let lhs = self.parse_primary()?;
        let op = match self.peek() {
            Some(Token::EqEq) => Some(CompareOp::Eq),
            Some(Token::BangEq) => Some(CompareOp::Ne),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let rhs = self.parse_primary()?;
            return Ok(Expr::Compare {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            });
        }
        Ok(lhs)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let pos = self.peek_position();
        let Some(t) = self.tokens.get(self.cursor) else {
            return Err(ParseError::new(
                pos,
                "expected expression but reached end of file",
            ));
        };
        match &t.token {
            Token::LParen => {
                self.advance();
                let inner = self.parse_expr()?;
                self.expect(&Token::RParen, "parenthesized expression")?;
                Ok(inner)
            }
            Token::True => {
                self.advance();
                Ok(Expr::Literal(Literal::Bool(true)))
            }
            Token::False => {
                self.advance();
                Ok(Expr::Literal(Literal::Bool(false)))
            }
            Token::Str(s) => {
                let s = s.clone();
                self.advance();
                Ok(Expr::Literal(Literal::Str(s)))
            }
            Token::Num(n) => {
                let n = *n;
                self.advance();
                Ok(Expr::Literal(Literal::Num(n)))
            }
            Token::Ident(ident) => {
                // Facet access: <facet>.<field>. The `ident` MUST be
                // one of the four known facets; anything else is a
                // parse error (bare identifiers aren't values in this
                // language).
                let facet = match ident.as_ref() {
                    "principal" => Facet::Principal,
                    "resource" => Facet::Resource,
                    "action" => Facet::Action,
                    "context" => Facet::Context,
                    other => {
                        return Err(ParseError::new(
                            t.position,
                            format!(
                                "unknown facet `{other}` — expected one of `principal`, `resource`, `action`, `context`",
                            ),
                        ));
                    }
                };
                self.advance();
                self.expect(
                    &Token::Dot,
                    "facet access (expected `.` after facet name)",
                )?;
                let field = self.expect_ident("facet field name")?;
                Ok(Expr::Var { facet, field })
            }
            other => Err(ParseError::new(
                t.position,
                format!("expected expression, found {}", other.describe()),
            )),
        }
    }
}
