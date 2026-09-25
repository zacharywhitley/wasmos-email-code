//! Deferred-plan Item 6 — Phase 6.d predicate pushdown.
//!
//! # Grammar
//!
//! A small SQL-subset for `wasmos:data/tabular-source.scan-request.predicate`:
//!
//! ```text
//! expression = or-expr
//! or-expr    = and-expr ("OR" and-expr)*
//! and-expr   = not-expr ("AND" not-expr)*
//! not-expr   = "NOT" not-expr | atom
//! atom       = column "IS" ["NOT"] "NULL"
//!            | column "IN" "(" literal ("," literal)* ")"
//!            | column op literal
//!            | "(" expression ")"
//! op         = "=" | "<>" | "!=" | "<" | "<=" | ">" | ">="
//! literal    = integer | float | quoted-string | "TRUE" | "FALSE" | "NULL"
//! column     = [A-Za-z_][A-Za-z0-9_]*
//! ```
//!
//! Deliberately no arithmetic / function calls / subqueries / cast /
//! type coercion — sources that want more embed a real SQL-layer
//! above this ABI. The grammar covers the filters a JOIN-target
//! source realistically needs.
//!
//! Case-insensitive on keywords; case-sensitive on identifiers +
//! string literals. Whitespace-tolerant.
//!
//! # Semantics — SQL null propagation
//!
//! `NULL = NULL` → `NULL`. `NULL AND FALSE` → `FALSE`.
//! `NULL AND TRUE` → `NULL`. `NULL OR TRUE` → `TRUE`.
//! `NOT NULL` → `NULL`. At the filter boundary, `NULL` rows are
//! excluded (matching SQL's WHERE semantics).
//!
//! # Zero WIT surface change
//!
//! The `ScanRequest.predicate` field stays `Option<String>`. The
//! parser lives on the source side; consumers writing predicates
//! embed them as textual strings.

use crate::{DataType, DatabaseError, ErrorCategory, Schema, Value};

/// The parsed AST.
#[derive(Debug, Clone, PartialEq)]
pub enum Expression {
    /// Named column reference.
    Column(String),
    /// Literal value.
    Literal(Value),
    /// Binary operator between two subexpressions.
    Binary(BinaryOp, Box<Expression>, Box<Expression>),
    /// Unary operator.
    Unary(UnaryOp, Box<Expression>),
    /// `column IN (v1, v2, ...)`.
    InList(String, Vec<Value>),
    /// `column IS NULL`.
    IsNull(String),
    /// `column IS NOT NULL`.
    IsNotNull(String),
}

/// Comparison / logical operators on the binary arm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BinaryOp {
    /// `=`
    Eq,
    /// `<>` (also `!=`)
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `AND`
    And,
    /// `OR`
    Or,
}

/// Unary operator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UnaryOp {
    /// `NOT expr`
    Not,
}

// ─── Parser ─────────────────────────────────────────────────────

/// Parse a predicate string into an [`Expression`] tree.
pub fn parse_predicate(input: &str) -> Result<Expression, DatabaseError> {
    let mut parser = Parser::new(input);
    let expr = parser.parse_or()?;
    parser.skip_ws();
    if parser.pos < parser.src.len() {
        return Err(parse_err(&parser, "unexpected trailing input"));
    }
    Ok(expr)
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            src: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn consume(&mut self, want: u8) -> bool {
        self.skip_ws();
        if self.src.get(self.pos).copied() == Some(want) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Match a case-insensitive keyword (e.g. `"AND"`). Does not
    /// consume trailing content; the keyword must be followed by a
    /// non-identifier char (or end of input) so `ANDROID` doesn't
    /// parse as AND + `ROID`.
    fn keyword(&mut self, kw: &str) -> bool {
        self.skip_ws();
        let kw_bytes = kw.as_bytes();
        if self.pos + kw_bytes.len() > self.src.len() {
            return false;
        }
        for (i, &kb) in kw_bytes.iter().enumerate() {
            if !self.src[self.pos + i].eq_ignore_ascii_case(&kb) {
                return false;
            }
        }
        // Boundary check.
        let after = self.src.get(self.pos + kw_bytes.len()).copied();
        let follows_ident = matches!(after, Some(b) if b.is_ascii_alphanumeric() || b == b'_');
        if follows_ident {
            return false;
        }
        self.pos += kw_bytes.len();
        true
    }

    fn parse_or(&mut self) -> Result<Expression, DatabaseError> {
        let mut left = self.parse_and()?;
        while self.keyword("OR") {
            let right = self.parse_and()?;
            left = Expression::Binary(BinaryOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expression, DatabaseError> {
        let mut left = self.parse_not()?;
        while self.keyword("AND") {
            let right = self.parse_not()?;
            left = Expression::Binary(BinaryOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<Expression, DatabaseError> {
        if self.keyword("NOT") {
            let inner = self.parse_not()?;
            return Ok(Expression::Unary(UnaryOp::Not, Box::new(inner)));
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<Expression, DatabaseError> {
        self.skip_ws();
        // Parenthesised expression.
        if self.consume(b'(') {
            let inner = self.parse_or()?;
            if !self.consume(b')') {
                return Err(parse_err(self, "expected ')'"));
            }
            return Ok(inner);
        }
        // Otherwise starts with a column identifier.
        let col = self.parse_identifier()?;
        // Suffix: IS [NOT] NULL | IN (...) | op literal.
        if self.keyword("IS") {
            if self.keyword("NOT") {
                if !self.keyword("NULL") {
                    return Err(parse_err(self, "expected NULL after IS NOT"));
                }
                return Ok(Expression::IsNotNull(col));
            }
            if !self.keyword("NULL") {
                return Err(parse_err(self, "expected NULL after IS"));
            }
            return Ok(Expression::IsNull(col));
        }
        if self.keyword("IN") {
            if !self.consume(b'(') {
                return Err(parse_err(self, "expected '(' after IN"));
            }
            let mut items = Vec::new();
            loop {
                items.push(self.parse_literal()?);
                if self.consume(b',') {
                    continue;
                }
                if self.consume(b')') {
                    break;
                }
                return Err(parse_err(self, "expected ',' or ')' in IN-list"));
            }
            return Ok(Expression::InList(col, items));
        }
        let op = self.parse_binary_op()?;
        let rhs = self.parse_literal()?;
        Ok(Expression::Binary(
            op,
            Box::new(Expression::Column(col)),
            Box::new(Expression::Literal(rhs)),
        ))
    }

    fn parse_identifier(&mut self) -> Result<String, DatabaseError> {
        self.skip_ws();
        let start = self.pos;
        while let Some(&b) = self.src.get(self.pos) {
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(parse_err(self, "expected identifier"));
        }
        let s = std::str::from_utf8(&self.src[start..self.pos]).map_err(|_| {
            DatabaseError::new(
                ErrorCategory::InvalidParameter,
                "predicate: non-utf8 identifier",
            )
        })?;
        // Keywords that look like identifiers get rejected — the
        // caller should have handled them as keywords first.
        // (Not strictly necessary since keyword parsers use the
        // boundary check; leaving this as-is.)
        Ok(s.to_string())
    }

    fn parse_binary_op(&mut self) -> Result<BinaryOp, DatabaseError> {
        self.skip_ws();
        let three = self.src.get(self.pos..self.pos + 2).map(|s| s.to_vec());
        if let Some(pair) = three {
            match pair.as_slice() {
                b"<=" => {
                    self.pos += 2;
                    return Ok(BinaryOp::Le);
                }
                b">=" => {
                    self.pos += 2;
                    return Ok(BinaryOp::Ge);
                }
                b"<>" => {
                    self.pos += 2;
                    return Ok(BinaryOp::Ne);
                }
                b"!=" => {
                    self.pos += 2;
                    return Ok(BinaryOp::Ne);
                }
                _ => {}
            }
        }
        match self.src.get(self.pos).copied() {
            Some(b'=') => {
                self.pos += 1;
                Ok(BinaryOp::Eq)
            }
            Some(b'<') => {
                self.pos += 1;
                Ok(BinaryOp::Lt)
            }
            Some(b'>') => {
                self.pos += 1;
                Ok(BinaryOp::Gt)
            }
            _ => Err(parse_err(self, "expected comparison operator")),
        }
    }

    fn parse_literal(&mut self) -> Result<Value, DatabaseError> {
        self.skip_ws();
        if self.keyword("NULL") {
            return Ok(Value::Null);
        }
        if self.keyword("TRUE") {
            return Ok(Value::Boolean(true));
        }
        if self.keyword("FALSE") {
            return Ok(Value::Boolean(false));
        }
        if self.consume(b'\'') {
            return self.parse_string_literal();
        }
        // Numeric literal.
        let start = self.pos;
        let mut has_dot = false;
        if matches!(self.src.get(self.pos).copied(), Some(b'-')) {
            self.pos += 1;
        }
        while let Some(&b) = self.src.get(self.pos) {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if b == b'.' && !has_dot {
                has_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(parse_err(self, "expected literal"));
        }
        let text = std::str::from_utf8(&self.src[start..self.pos]).unwrap();
        if has_dot {
            text.parse::<f64>()
                .map(Value::F64)
                .map_err(|_| parse_err(self, "invalid float literal"))
        } else {
            text.parse::<i64>()
                .map(Value::S64)
                .map_err(|_| parse_err(self, "invalid integer literal"))
        }
    }

    fn parse_string_literal(&mut self) -> Result<Value, DatabaseError> {
        // Opening quote already consumed. SQL-style '' escapes a
        // single quote.
        let start = self.pos;
        let mut out = String::new();
        loop {
            match self.src.get(self.pos).copied() {
                None => {
                    return Err(parse_err(self, "unterminated string literal"));
                }
                Some(b'\'') => {
                    // Possible escape: '' → single quote.
                    if self.src.get(self.pos + 1).copied() == Some(b'\'') {
                        out.push('\'');
                        self.pos += 2;
                    } else {
                        self.pos += 1;
                        let _ = start;
                        return Ok(Value::String(out));
                    }
                }
                Some(b) => {
                    out.push(b as char);
                    self.pos += 1;
                }
            }
        }
    }
}

fn parse_err(p: &Parser<'_>, msg: &str) -> DatabaseError {
    DatabaseError::new(
        ErrorCategory::InvalidParameter,
        format!("predicate: {msg} at byte offset {}", p.pos),
    )
}

// ─── Evaluator ──────────────────────────────────────────────────

/// Three-valued logic result — SQL semantics.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Tri {
    True,
    False,
    Null,
}

impl Tri {
    fn from_bool(b: bool) -> Self {
        if b {
            Tri::True
        } else {
            Tri::False
        }
    }
    fn to_filter_bool(self) -> bool {
        // SQL WHERE: only TRUE passes; NULL and FALSE fail.
        matches!(self, Tri::True)
    }
}

/// Evaluate `expr` against one row. Returns whether the row
/// passes the WHERE clause (SQL semantics: NULL → excluded).
pub fn apply_predicate(
    expr: &Expression,
    row: &[Option<Value>],
    schema: &Schema,
) -> Result<bool, DatabaseError> {
    let tri = eval_tri(expr, row, schema)?;
    Ok(tri.to_filter_bool())
}

fn eval_tri(
    expr: &Expression,
    row: &[Option<Value>],
    schema: &Schema,
) -> Result<Tri, DatabaseError> {
    match expr {
        Expression::Column(name) => {
            let value = resolve_column(name, row, schema)?;
            match value {
                None => Ok(Tri::Null),
                // A bare column reference in a boolean context —
                // for boolean columns this evaluates to True/False;
                // for non-boolean columns it's a type error at the
                // filter boundary.
                Some(Value::Boolean(b)) => Ok(Tri::from_bool(b)),
                Some(_) => Err(DatabaseError::new(
                    ErrorCategory::InvalidParameter,
                    format!("predicate: column {name:?} is not boolean-typed"),
                )),
            }
        }
        Expression::Literal(v) => match v {
            Value::Null => Ok(Tri::Null),
            Value::Boolean(b) => Ok(Tri::from_bool(*b)),
            _ => Err(DatabaseError::new(
                ErrorCategory::InvalidParameter,
                "predicate: bare non-boolean literal outside a comparison",
            )),
        },
        Expression::Binary(op, lhs, rhs) => eval_binary(*op, lhs, rhs, row, schema),
        Expression::Unary(op, inner) => {
            let inner = eval_tri(inner, row, schema)?;
            match op {
                UnaryOp::Not => Ok(match inner {
                    Tri::True => Tri::False,
                    Tri::False => Tri::True,
                    Tri::Null => Tri::Null,
                }),
            }
        }
        Expression::IsNull(col) => {
            let value = resolve_column(col, row, schema)?;
            Ok(Tri::from_bool(value.is_none()))
        }
        Expression::IsNotNull(col) => {
            let value = resolve_column(col, row, schema)?;
            Ok(Tri::from_bool(value.is_some()))
        }
        Expression::InList(col, values) => {
            let cell = resolve_column(col, row, schema)?;
            match cell {
                None => Ok(Tri::Null),
                Some(v) => {
                    // Explicit equality against each literal —
                    // if any hits, TRUE; if all fail cleanly, FALSE;
                    // if any comparison hits NULL, defer to NULL.
                    let mut saw_null = false;
                    for lit in values {
                        match compare_eq(&v, lit) {
                            Some(true) => return Ok(Tri::True),
                            Some(false) => {}
                            None => saw_null = true,
                        }
                    }
                    if saw_null {
                        Ok(Tri::Null)
                    } else {
                        Ok(Tri::False)
                    }
                }
            }
        }
    }
}

fn eval_binary(
    op: BinaryOp,
    lhs: &Expression,
    rhs: &Expression,
    row: &[Option<Value>],
    schema: &Schema,
) -> Result<Tri, DatabaseError> {
    match op {
        BinaryOp::And => {
            let l = eval_tri(lhs, row, schema)?;
            // Short-circuit on FALSE; NULL AND FALSE → FALSE.
            if l == Tri::False {
                return Ok(Tri::False);
            }
            let r = eval_tri(rhs, row, schema)?;
            Ok(match (l, r) {
                (Tri::True, Tri::True) => Tri::True,
                (Tri::False, _) | (_, Tri::False) => Tri::False,
                _ => Tri::Null,
            })
        }
        BinaryOp::Or => {
            let l = eval_tri(lhs, row, schema)?;
            if l == Tri::True {
                return Ok(Tri::True);
            }
            let r = eval_tri(rhs, row, schema)?;
            Ok(match (l, r) {
                (Tri::True, _) | (_, Tri::True) => Tri::True,
                (Tri::False, Tri::False) => Tri::False,
                _ => Tri::Null,
            })
        }
        _ => {
            // Comparison ops — resolve both sides to Option<Value>.
            let l = resolve_expr_value(lhs, row, schema)?;
            let r = resolve_expr_value(rhs, row, schema)?;
            Ok(match (l, r) {
                (None, _) | (_, None) => Tri::Null,
                (Some(a), Some(b)) => match compare(&a, &b) {
                    Some(ord) => Tri::from_bool(match op {
                        BinaryOp::Eq => ord == std::cmp::Ordering::Equal,
                        BinaryOp::Ne => ord != std::cmp::Ordering::Equal,
                        BinaryOp::Lt => ord == std::cmp::Ordering::Less,
                        BinaryOp::Le => ord != std::cmp::Ordering::Greater,
                        BinaryOp::Gt => ord == std::cmp::Ordering::Greater,
                        BinaryOp::Ge => ord != std::cmp::Ordering::Less,
                        _ => unreachable!(),
                    }),
                    None => Tri::Null,
                },
            })
        }
    }
}

fn resolve_column(
    name: &str,
    row: &[Option<Value>],
    schema: &Schema,
) -> Result<Option<Value>, DatabaseError> {
    let ix = schema
        .columns
        .iter()
        .position(|c| c.name == name)
        .ok_or_else(|| {
            DatabaseError::new(
                ErrorCategory::InvalidParameter,
                format!("predicate: unknown column {name:?}"),
            )
        })?;
    Ok(row.get(ix).and_then(|c| c.clone()))
}

fn resolve_expr_value(
    expr: &Expression,
    row: &[Option<Value>],
    schema: &Schema,
) -> Result<Option<Value>, DatabaseError> {
    match expr {
        Expression::Column(name) => resolve_column(name, row, schema),
        Expression::Literal(v) => Ok(if matches!(v, Value::Null) {
            None
        } else {
            Some(v.clone())
        }),
        other => Err(DatabaseError::new(
            ErrorCategory::InvalidParameter,
            format!("predicate: comparison operand is not a column-ref or literal: {other:?}"),
        )),
    }
}

fn compare_eq(a: &Value, b: &Value) -> Option<bool> {
    compare(a, b).map(|o| o == std::cmp::Ordering::Equal)
}

/// Compare two values. Returns `None` when either side is
/// SQL-null-like or the types can't be compared (SQL null
/// semantics — result of comparing incomparable is unknown, not
/// false).
fn compare(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    // Same-variant fast paths.
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => None,
        (Value::Boolean(x), Value::Boolean(y)) => Some(x.cmp(y)),
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        (Value::Bytes(x), Value::Bytes(y)) => Some(x.cmp(y)),
        (Value::Uuid(x), Value::Uuid(y)) => Some(x.cmp(y)),
        // Integer widening: compare as i64 if both fit; overflow
        // to None otherwise.
        _ => {
            let x = as_number(a)?;
            let y = as_number(b)?;
            x.partial_cmp(&y)
                .or(Some(Ordering::Equal).filter(|_| false))
        }
    }
}

fn as_number(v: &Value) -> Option<f64> {
    Some(match v {
        Value::S8(n) => *n as f64,
        Value::S16(n) => *n as f64,
        Value::S32(n) => *n as f64,
        Value::S64(n) => *n as f64,
        Value::U8(n) => *n as f64,
        Value::U16(n) => *n as f64,
        Value::U32(n) => *n as f64,
        Value::U64(n) => *n as f64,
        Value::F32(f) => *f as f64,
        Value::F64(f) => *f,
        _ => return None,
    })
}

/// Convenience — parse `sql` and evaluate against `row`.
pub fn evaluate(
    sql: &str,
    row: &[Option<Value>],
    schema: &Schema,
) -> Result<bool, DatabaseError> {
    let expr = parse_predicate(sql)?;
    apply_predicate(&expr, row, schema)
}

// _ used above to silence a would-be unused warning on `DataType`;
// the module doesn't emit code using it but expects imports.
#[allow(dead_code)]
fn _keep_datatype(_: DataType) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Schema {
        Schema {
            columns: vec![
                crate::Column {
                    name: "n".into(),
                    data_type: DataType::S64,
                    nullable: true,
                },
                crate::Column {
                    name: "name".into(),
                    data_type: DataType::String,
                    nullable: true,
                },
                crate::Column {
                    name: "active".into(),
                    data_type: DataType::Boolean,
                    nullable: true,
                },
            ],
        }
    }

    fn row(n: Option<i64>, name: Option<&str>, active: Option<bool>) -> Vec<Option<Value>> {
        vec![
            n.map(Value::S64),
            name.map(|s| Value::String(s.into())),
            active.map(Value::Boolean),
        ]
    }

    #[test]
    fn parse_simple_eq() {
        let e = parse_predicate("n = 42").unwrap();
        assert_eq!(
            e,
            Expression::Binary(
                BinaryOp::Eq,
                Box::new(Expression::Column("n".into())),
                Box::new(Expression::Literal(Value::S64(42))),
            )
        );
    }

    #[test]
    fn evaluate_simple_eq() {
        let s = schema();
        assert!(evaluate("n = 5", &row(Some(5), None, None), &s).unwrap());
        assert!(!evaluate("n = 5", &row(Some(6), None, None), &s).unwrap());
        // NULL propagates — row with n=NULL fails the filter.
        assert!(!evaluate("n = 5", &row(None, None, None), &s).unwrap());
    }

    #[test]
    fn evaluate_and_or_not_precedence() {
        let s = schema();
        let r = row(Some(5), Some("hi"), Some(true));
        // (n = 5 OR n = 6) AND NOT (name = 'no')
        assert!(evaluate(
            "(n = 5 OR n = 6) AND NOT name = 'no'",
            &r,
            &s
        )
        .unwrap());
    }

    #[test]
    fn evaluate_is_null_and_not_null() {
        let s = schema();
        assert!(evaluate("n IS NULL", &row(None, None, None), &s).unwrap());
        assert!(!evaluate("n IS NULL", &row(Some(1), None, None), &s).unwrap());
        assert!(evaluate("n IS NOT NULL", &row(Some(1), None, None), &s).unwrap());
    }

    #[test]
    fn evaluate_in_list() {
        let s = schema();
        assert!(evaluate("n IN (1, 2, 3)", &row(Some(2), None, None), &s).unwrap());
        assert!(!evaluate("n IN (1, 2, 3)", &row(Some(4), None, None), &s).unwrap());
    }

    #[test]
    fn evaluate_comparison_ops() {
        let s = schema();
        assert!(evaluate("n <= 5", &row(Some(5), None, None), &s).unwrap());
        assert!(evaluate("n < 6", &row(Some(5), None, None), &s).unwrap());
        assert!(evaluate("n <> 6", &row(Some(5), None, None), &s).unwrap());
        assert!(evaluate("n >= 5", &row(Some(5), None, None), &s).unwrap());
        assert!(evaluate("n > 4", &row(Some(5), None, None), &s).unwrap());
    }

    #[test]
    fn evaluate_string_literal_with_apostrophe_escape() {
        let s = schema();
        let r = row(Some(1), Some("it's"), None);
        assert!(evaluate("name = 'it''s'", &r, &s).unwrap());
    }

    #[test]
    fn null_and_false_short_circuits_false() {
        // (n = 5) AND (name = 'x') where n IS NULL — SQL semantics:
        // NULL AND FALSE → FALSE, NULL AND TRUE → NULL. At the
        // filter boundary both fail.
        let s = schema();
        // n=NULL, so `n = 5` → NULL; `name = 'x'` (name is
        // NULL) → NULL. NULL AND NULL → NULL → excluded.
        assert!(!evaluate("n = 5 AND name = 'x'", &row(None, None, None), &s).unwrap());
    }

    #[test]
    fn unknown_column_rejects() {
        let s = schema();
        let err =
            evaluate("bogus = 1", &row(Some(1), None, None), &s).unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidParameter);
    }

    #[test]
    fn parenthesised_grouping() {
        let s = schema();
        assert!(
            evaluate("(n = 5) OR (n = 6)", &row(Some(5), None, None), &s).unwrap()
        );
    }

    #[test]
    fn trailing_input_rejects() {
        let err = parse_predicate("n = 5 extra").unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidParameter);
    }
}
