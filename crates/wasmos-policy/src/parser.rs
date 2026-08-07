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
    CompareOp, Effect, Expr, Facet, Import, IndexKey, Literal, LogicalOp, Policy, Rule, UntilClause,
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
    Version,
    Import,
    As,
    Allow,
    Deny,
    If,
    On,
    Until,
    While,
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
    LBracket,
    RBracket,
    Dot,
    Comma,
    EqEq,
    BangEq,
    Star,
    // Literals + identifiers
    Ident(Arc<str>),
    Str(Arc<str>),
    Num(f64),
    /// A duration literal like `24h`, `30m`, `1d`. Carries the value in
    /// seconds. Suffix set: `s`, `m` (minutes), `h`, `d`, `w`.
    Duration(u64),
}

impl Token {
    fn describe(&self) -> String {
        match self {
            Token::Policy => "keyword `policy`".into(),
            Token::Version => "keyword `version`".into(),
            Token::Import => "keyword `import`".into(),
            Token::As => "keyword `as`".into(),
            Token::Allow => "keyword `allow`".into(),
            Token::Deny => "keyword `deny`".into(),
            Token::If => "keyword `if`".into(),
            Token::On => "keyword `on`".into(),
            Token::Until => "keyword `until`".into(),
            Token::While => "keyword `while`".into(),
            Token::And => "keyword `and`".into(),
            Token::Or => "keyword `or`".into(),
            Token::Not => "keyword `not`".into(),
            Token::True => "literal `true`".into(),
            Token::False => "literal `false`".into(),
            Token::LBrace => "`{`".into(),
            Token::RBrace => "`}`".into(),
            Token::LParen => "`(`".into(),
            Token::RParen => "`)`".into(),
            Token::LBracket => "`[`".into(),
            Token::RBracket => "`]`".into(),
            Token::Dot => "`.`".into(),
            Token::Comma => "`,`".into(),
            Token::EqEq => "`==`".into(),
            Token::BangEq => "`!=`".into(),
            Token::Star => "`*`".into(),
            Token::Ident(s) => format!("identifier `{s}`"),
            Token::Str(_) => "string literal".into(),
            Token::Num(_) => "numeric literal".into(),
            Token::Duration(_) => "duration literal".into(),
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
            b'[' => Some(Token::LBracket),
            b']' => Some(Token::RBracket),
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

        // Numeric literal — integers, `<int>.<int>` decimals, or a
        // duration literal (`<int><s|m|h|d|w>`, integer-only,
        // suffix-immediate).
        if c.is_ascii_digit() {
            let mut end = i + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let saw_decimal = if end < bytes.len()
                && bytes[end] == b'.'
                && end + 1 < bytes.len()
                && bytes[end + 1].is_ascii_digit()
            {
                end += 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                true
            } else {
                false
            };
            let raw = &src[i..end];
            // Duration suffix — only on pure integers (24h ok; 1.5h not).
            if !saw_decimal
                && end < bytes.len()
                && matches!(bytes[end], b's' | b'm' | b'h' | b'd' | b'w')
                // Next char must not be an ident continuation, or we'd
                // mis-lex `1meta` as `1m` + `eta`.
                && (end + 1 >= bytes.len()
                    || !(bytes[end + 1].is_ascii_alphanumeric() || bytes[end + 1] == b'_'))
            {
                let n: u64 = raw.parse().map_err(|_| {
                    ParseError::new(
                        Position::new(start_line, start_col),
                        format!("could not parse integer for duration `{raw}`"),
                    )
                })?;
                let mult: u64 = match bytes[end] {
                    b's' => 1,
                    b'm' => 60,
                    b'h' => 3600,
                    b'd' => 86_400,
                    b'w' => 604_800,
                    _ => unreachable!(),
                };
                let secs = n.checked_mul(mult).ok_or_else(|| {
                    ParseError::new(
                        Position::new(start_line, start_col),
                        format!("duration `{raw}{}` overflows u64", bytes[end] as char),
                    )
                })?;
                // consume digits + suffix.
                for _ in i..=end {
                    bump(bytes, &mut i, &mut line, &mut col);
                }
                out.push(TokenWithSpan {
                    token: Token::Duration(secs),
                    position: Position::new(start_line, start_col),
                });
                continue;
            }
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
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let word = &src[i..end];
            let tok = match word {
                "policy" => Token::Policy,
                "version" => Token::Version,
                "import" => Token::Import,
                "as" => Token::As,
                "allow" => Token::Allow,
                "deny" => Token::Deny,
                "if" => Token::If,
                "on" => Token::On,
                "until" => Token::Until,
                "while" => Token::While,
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
        let eof_position = tokens.last().map_or(Position::new(1, 1), |t| t.position);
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
        // Optional `version "..."` — D-017 Phase-2 grammar extension.
        let version = if matches!(self.peek(), Some(Token::Version)) {
            self.advance();
            Some(self.expect_string_literal("policy version")?)
        } else {
            None
        };
        self.expect(&Token::LBrace, "policy body")?;

        // Imports come before rules — D-017 Phase-2. Parsed in source
        // order; the compiler defends against duplicate aliases.
        let mut imports = Vec::new();
        while matches!(self.peek(), Some(Token::Import)) {
            imports.push(self.parse_import()?);
        }

        let mut rules = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace) | None) {
            rules.push(self.parse_rule()?);
        }
        self.expect(&Token::RBrace, "policy body closing brace")?;
        Ok(Policy {
            name,
            version,
            imports,
            rules,
        })
    }

    fn parse_import(&mut self) -> Result<Import, ParseError> {
        self.expect(&Token::Import, "import statement")?;
        let path = self.expect_string_literal("import path")?;
        // Optional `as <IDENT>` — defaults to trailing path segment.
        let alias = if matches!(self.peek(), Some(Token::As)) {
            self.advance();
            self.expect_ident("import alias")?
        } else {
            Arc::from(default_alias_for(&path))
        };
        Ok(Import { path, alias })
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

        // action_spec: (IDENT | '*') '.' (IDENT | '*') '(' (IDENT | '*') ')'
        // Phase-2 accepts `*` in the operation slot and in the resource
        // slot in addition to the namespace slot.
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
        let action_operation = self.expect_ident_or_wildcard("action operation")?;
        self.expect(&Token::LParen, "action spec (expected `(` after operation)")?;
        let resource_var = self.expect_ident_or_wildcard("resource variable")?;
        self.expect(
            &Token::RParen,
            "action spec (expected `)` after resource variable)",
        )?;

        // Optional `if <expr>` and/or `on <expr>`. `on` is documented
        // as "extra scope narrower" — semantically equivalent to `if`
        // per the D-017 grammar. When both are present we AND them; the
        // stylistic distinction survives in the source but the AST
        // collapses them. `until` / `while` are the D-017 Phase-2
        // temporal caveats — parsed once each (a second occurrence is
        // a syntax error).
        let mut condition: Option<Expr> = None;
        let mut until: Option<UntilClause> = None;
        let mut while_condition: Option<Expr> = None;
        loop {
            match self.peek() {
                Some(Token::If) => {
                    self.advance();
                    let e = self.parse_expr()?;
                    condition = Some(and_merge(condition, e));
                }
                Some(Token::On) => {
                    self.advance();
                    let e = self.parse_expr()?;
                    condition = Some(and_merge(condition, e));
                }
                Some(Token::Until) => {
                    let pos = self.peek_position();
                    self.advance();
                    if until.is_some() {
                        return Err(ParseError::new(pos, "duplicate `until` clause on rule"));
                    }
                    until = Some(self.parse_until_clause()?);
                }
                Some(Token::While) => {
                    let pos = self.peek_position();
                    self.advance();
                    if while_condition.is_some() {
                        return Err(ParseError::new(pos, "duplicate `while` clause on rule"));
                    }
                    while_condition = Some(self.parse_expr()?);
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
            until,
            while_condition,
        })
    }

    /// Consume either an identifier OR the `*` token, returning the
    /// text form (identifiers as-is, `*` as `Arc::from("*")`). Used for
    /// D-017 Phase-2's operation-slot and resource-slot wildcards.
    fn expect_ident_or_wildcard(&mut self, ctx: &str) -> Result<Arc<str>, ParseError> {
        let pos = self.peek_position();
        let Some(t) = self.tokens.get(self.cursor) else {
            return Err(ParseError::new(
                pos,
                format!("expected identifier or `*` for {ctx} but reached end of file"),
            ));
        };
        match &t.token {
            Token::Star => {
                self.cursor += 1;
                Ok(Arc::from("*"))
            }
            Token::Ident(s) => {
                let s = s.clone();
                self.cursor += 1;
                Ok(s)
            }
            other => Err(ParseError::new(
                t.position,
                format!(
                    "expected identifier or `*` for {ctx}, found {}",
                    other.describe()
                ),
            )),
        }
    }

    fn parse_until_clause(&mut self) -> Result<UntilClause, ParseError> {
        let pos = self.peek_position();
        let Some(t) = self.tokens.get(self.cursor) else {
            return Err(ParseError::new(
                pos,
                "expected `until` operand (RFC3339 string, duration, or facet access) \
                 but reached end of file",
            ));
        };
        match &t.token {
            Token::Str(s) => {
                let s = s.clone();
                self.cursor += 1;
                Ok(UntilClause::Rfc3339(s))
            }
            Token::Duration(n) => {
                let n = *n;
                self.cursor += 1;
                Ok(UntilClause::Duration(n))
            }
            Token::Ident(ident) => {
                // Facet access: <facet>.<field>. Reuse the facet-name
                // validation from expression parsing.
                let facet = parse_facet_name(ident, t.position)?;
                self.cursor += 1;
                self.expect(
                    &Token::Dot,
                    "`until` facet access (expected `.` after facet name)",
                )?;
                let field = self.expect_ident("`until` facet field name")?;
                Ok(UntilClause::Facet { facet, field })
            }
            other => Err(ParseError::new(
                t.position,
                format!(
                    "expected `until` operand (RFC3339 string, duration like `24h`, \
                     or facet access like `context.expiry`), found {}",
                    other.describe()
                ),
            )),
        }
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
                // `<ident>.<ident>` is either a facet access (when the
                // leading ident is one of the four known facets) or a
                // predicate-library reference (D-017 Phase-2) — the
                // compiler resolves aliases against the policy's
                // import list.
                let leading = ident.clone();
                let leading_pos = t.position;
                let is_facet = matches!(
                    leading.as_ref(),
                    "principal" | "resource" | "action" | "context"
                );
                self.advance();
                // Bare identifier (no trailing `.`) is only meaningful
                // when it's a facet — even then the DSL requires a
                // field, so the error message stays "unknown facet"
                // for the not-a-facet branch (matches Phase-1 behavior
                // — the parser still points at the offending name).
                if !matches!(self.peek(), Some(Token::Dot)) {
                    if !is_facet {
                        return Err(ParseError::new(
                            leading_pos,
                            format!(
                                "unknown facet `{leading}` — expected one of `principal`, `resource`, `action`, `context` (or a predicate reference like `<alias>.<name>`)",
                            ),
                        ));
                    }
                    // A facet ident with no `.` — fall through to the
                    // usual `expect Dot` error path, which points at
                    // the next token.
                }
                self.expect(
                    &Token::Dot,
                    "facet or predicate access (expected `.` after name)",
                )?;
                let tail = self.expect_ident("facet field or predicate name")?;
                match leading.as_ref() {
                    "principal" | "resource" | "action" | "context" => {
                        let facet = match leading.as_ref() {
                            "principal" => Facet::Principal,
                            "resource" => Facet::Resource,
                            "action" => Facet::Action,
                            _ => Facet::Context,
                        };
                        // D-017 Phase-3: optional `[<STRING>]` indexer
                        // for facet-key-wildcard-in-comparisons syntax.
                        // The bracketed key is always a string literal;
                        // the exact string `"*"` decodes to the
                        // wildcard marker at AST-construction time.
                        if matches!(self.peek(), Some(Token::LBracket)) {
                            self.advance();
                            let key_str = self.expect_string_literal(
                                "indexed facet key (expected `[\"<key>\"]`)",
                            )?;
                            self.expect(
                                &Token::RBracket,
                                "indexed facet access (expected `]` after key)",
                            )?;
                            let key = if key_str.as_ref() == "*" {
                                IndexKey::Wildcard
                            } else {
                                IndexKey::Exact(key_str)
                            };
                            Ok(Expr::Index {
                                facet,
                                field: tail,
                                key,
                            })
                        } else {
                            Ok(Expr::Var { facet, field: tail })
                        }
                    }
                    _ => {
                        // D-017 Phase-3: optional argument list on a
                        // predicate reference. `<alias>.<name>(arg,
                        // ...)` — args are ordinary expressions
                        // evaluated in the caller's scope.
                        let args = if matches!(self.peek(), Some(Token::LParen)) {
                            self.advance();
                            self.parse_predicate_args()?
                        } else {
                            Vec::new()
                        };
                        Ok(Expr::Predicate {
                            alias: leading,
                            name: tail,
                            args,
                        })
                    }
                }
            }
            other => Err(ParseError::new(
                t.position,
                format!("expected expression, found {}", other.describe()),
            )),
        }
    }

    /// Parse the argument list of a predicate reference — after the
    /// opening `(` has already been consumed. Returns the args in
    /// source order; consumes the closing `)`. Zero-arg empty-parens
    /// (`<pred>()`) yield an empty vec. D-017 Phase-3.
    fn parse_predicate_args(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut args = Vec::new();
        if matches!(self.peek(), Some(Token::RParen)) {
            self.advance();
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            match self.peek() {
                Some(Token::Comma) => {
                    self.advance();
                }
                Some(Token::RParen) => {
                    self.advance();
                    break;
                }
                Some(other) => {
                    return Err(ParseError::new(
                        self.peek_position(),
                        format!(
                            "expected `,` or `)` in predicate argument list, found {}",
                            other.describe()
                        ),
                    ));
                }
                None => {
                    return Err(ParseError::new(
                        self.peek_position(),
                        "expected `,` or `)` in predicate argument list but reached end of file",
                    ));
                }
            }
        }
        Ok(args)
    }
}

/// Merge a fresh predicate expression into an accumulator via AND.
fn and_merge(prev: Option<Expr>, next: Expr) -> Expr {
    match prev {
        None => next,
        Some(prev) => Expr::Logical {
            op: LogicalOp::And,
            lhs: Box::new(prev),
            rhs: Box::new(next),
        },
    }
}

/// Parse the facet-name spelling into a [`Facet`], erroring at
/// `position` if the name isn't one of the four known facets.
fn parse_facet_name(ident: &str, position: Position) -> Result<Facet, ParseError> {
    match ident {
        "principal" => Ok(Facet::Principal),
        "resource" => Ok(Facet::Resource),
        "action" => Ok(Facet::Action),
        "context" => Ok(Facet::Context),
        other => Err(ParseError::new(
            position,
            format!(
                "unknown facet `{other}` — expected one of `principal`, `resource`, `action`, `context`",
            ),
        )),
    }
}

/// Compute the default alias for an `import "path"` with no `as`
/// clause: the trailing `/`-separated segment, sanitized to ASCII
/// alphanumerics + `_` (non-conforming chars fall back to `import`).
#[must_use]
pub(crate) fn default_alias_for(path: &str) -> String {
    let segment = path.rsplit('/').next().unwrap_or(path);
    // Common case: segment is already a valid identifier.
    if !segment.is_empty()
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !segment.as_bytes()[0].is_ascii_digit()
    {
        return segment.to_string();
    }
    // Otherwise strip non-identifier chars.
    let mut out: String = segment
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out = format!("import_{out}");
    }
    out
}
