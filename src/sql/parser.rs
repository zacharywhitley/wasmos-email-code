//! CALL-statement parser + `is_call_statement` prefix detector.
//!
//! Extracted from `sql.rs` unchanged. Slice 11's CALL surface fronts
//! a deliberately narrow grammar — real SQL parsing lands with
//! sqlparser-rs adoption — but the split lets the parser evolve
//! independent of the `SqlService` executor. The `call_parser_tests`
//! module lives here alongside its target so failures point at the
//! parser file directly.

use super::SqlError;
use crate::projections::Value;

/// True iff the SQL text is a CALL statement. Case-insensitive
/// prefix match on the trimmed input; adequate for slice 11 since
/// callers feed the SqlService controlled text.
pub(super) fn is_call_statement(sql: &str) -> bool {
    let trimmed = sql.trim_start();
    if trimmed.len() < 5 {
        return false;
    }
    trimmed[..5].eq_ignore_ascii_case("call ")
        || trimmed[..4].eq_ignore_ascii_case("call")
            && matches!(trimmed.as_bytes().get(4), Some(b'\t' | b'\n' | b'('))
}

/// Parse `CALL "schema.procedure"()` or `CALL schema.procedure(arg,
/// arg)` into (schema, procedure, args). Slice 11 supports:
///
/// - Fully-qualified quoted names: `CALL "wasmos.system.refresh"()`
/// - Fully-qualified unquoted names: `CALL wasmos.system.refresh()`
/// - Argument literals: single-quoted strings, integers, floats,
///   `NULL` (case-insensitive)
///
/// Both the `(...)` scan and the argument split honour SQL single-
/// quote strings: commas and parens inside `'...'` are literal. An
/// embedded single quote is written as `''` (SQL-standard); backslash
/// escapes are deliberately NOT supported because SQL does not treat
/// `\` as an escape inside single-quoted string literals.
///
/// Real SQL parsing lands with sqlparser-rs adoption; this parser is
/// deliberately narrow — enough to route the CALL surface's controlled
/// callers correctly, including scheduler triggers and capability
/// constraint JSON literals whose payloads contain commas.
pub(super) fn parse_call(sql: &str) -> Result<(String, String, Vec<Value>), SqlError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    // Strip the CALL keyword.
    if trimmed.len() < 4 || !trimmed[..4].eq_ignore_ascii_case("call") {
        return Err(SqlError::Syntax(format!(
            "expected CALL statement, got: {sql}"
        )));
    }
    let rest = trimmed[4..].trim_start();

    // Find opening paren — but only outside a single-quoted string,
    // in case a bizarre future FQN quoting scheme puts one there.
    // Practically the FQN doesn't contain `'`, but scanning quote-
    // aware here costs nothing and keeps the two paren-scanning paths
    // consistent.
    let paren_open = find_unquoted(rest, b'(').ok_or_else(|| {
        SqlError::Syntax("CALL: missing '('".into())
    })?;
    let fqn_raw = rest[..paren_open].trim();

    // Locate the matching close paren scanning quote-aware from after
    // the open. Anything after the close paren must be whitespace (or
    // already-trimmed trailing `;`) — reject stray tokens rather than
    // silently ignoring them.
    let after_open = &rest[paren_open + 1..];
    let close_offset = find_unquoted(after_open, b')').ok_or_else(|| {
        SqlError::Syntax("CALL: missing ')'".into())
    })?;
    let args_raw = after_open[..close_offset].trim();
    let tail = after_open[close_offset + 1..].trim();
    if !tail.is_empty() {
        return Err(SqlError::Syntax(format!(
            "CALL: unexpected trailing tokens after ')': {tail}"
        )));
    }

    // Unquote the FQN if quoted.
    let fqn = if fqn_raw.starts_with('"') && fqn_raw.ends_with('"') && fqn_raw.len() >= 2 {
        &fqn_raw[1..fqn_raw.len() - 1]
    } else {
        fqn_raw
    };

    // Split fully-qualified name on the LAST dot: everything before is
    // the schema, last segment is the procedure. Handles nested
    // schema names like `wasmos.system.refresh` → schema=
    // `wasmos.system`, procedure=`refresh`.
    let last_dot = fqn
        .rfind('.')
        .ok_or_else(|| SqlError::Syntax(format!("CALL: name missing schema: {fqn}")))?;
    let schema = fqn[..last_dot].to_string();
    let procedure = fqn[last_dot + 1..].to_string();

    // Parse args — supports single-quoted strings (with `''` escape),
    // integers, floats, and `NULL`.
    let args = if args_raw.is_empty() {
        Vec::new()
    } else {
        parse_call_args(args_raw)?
    };

    Ok((schema, procedure, args))
}

/// Locate the first occurrence of `needle` in `s` that is NOT inside a
/// single-quoted string. `''` is treated as an escaped single quote
/// (SQL-standard), so it does NOT close the string. Returns `None`
/// when the byte is absent, or when the string it would fall in is
/// itself unterminated (the caller reports its own error message in
/// that case).
fn find_unquoted(s: &str, needle: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\'' {
                // SQL-standard `''` escape — a doubled quote inside a
                // string is a literal `'` and does NOT close the
                // string. Peek ahead to distinguish.
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_string = false;
                i += 1;
                continue;
            }
            i += 1;
        } else {
            if b == b'\'' {
                in_string = true;
                i += 1;
                continue;
            }
            if b == needle {
                return Some(i);
            }
            i += 1;
        }
    }
    None
}

/// Split `input` into argument tokens on unquoted commas, then decode
/// each token into a [`Value`]. String literals are single-quoted with
/// SQL-standard `''` for embedded quotes; unquoted tokens are decoded
/// as integer (i64), then float (f64), then `NULL` (case-insensitive),
/// in that order.
///
/// # Errors
///
/// * [`SqlError::Syntax`] — unterminated single-quoted string.
/// * [`SqlError::InvalidArgument`] — a token that is neither a valid
///   string literal, integer, float, nor `NULL`.
pub(super) fn parse_call_args(input: &str) -> Result<Vec<Value>, SqlError> {
    let tokens = split_call_args(input)?;
    let mut args = Vec::with_capacity(tokens.len());
    for raw in tokens {
        let s = raw.trim();
        if s.starts_with('\'') {
            // Must be a properly-closed quoted string ending at the
            // final byte of the token — `split_call_args` guarantees
            // it does, since it scans quote-aware. Decode `''` back
            // to `'`.
            if !s.ends_with('\'') || s.len() < 2 {
                return Err(SqlError::Syntax(format!(
                    "CALL: unterminated string literal: {s}"
                )));
            }
            let inner = &s[1..s.len() - 1];
            args.push(Value::String(inner.replace("''", "'")));
        } else if let Ok(n) = s.parse::<i64>() {
            args.push(Value::S64(n));
        } else if let Ok(f) = s.parse::<f64>() {
            args.push(Value::F64(f));
        } else if s.eq_ignore_ascii_case("null") {
            args.push(Value::Null);
        } else {
            return Err(SqlError::InvalidArgument(format!(
                "cannot parse CALL argument: {s}"
            )));
        }
    }
    Ok(args)
}

/// Tokenize `input` on unquoted commas, honouring SQL single-quoted
/// strings (`''` inside a string is an escaped quote, not a
/// terminator). Returns each raw token (still bearing its enclosing
/// `'…'` for string literals) in order. An unterminated string is a
/// [`SqlError::Syntax`].
fn split_call_args(input: &str) -> Result<Vec<&str>, SqlError> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    // `''` escape — consume both, stay inside string.
                    i += 2;
                    continue;
                }
                in_string = false;
                i += 1;
                continue;
            }
            i += 1;
        } else {
            match b {
                b'\'' => {
                    in_string = true;
                    i += 1;
                }
                b',' => {
                    out.push(&input[start..i]);
                    i += 1;
                    start = i;
                }
                _ => i += 1,
            }
        }
    }
    if in_string {
        return Err(SqlError::Syntax(format!(
            "CALL: unterminated string literal in argument list: {input}"
        )));
    }
    out.push(&input[start..]);
    Ok(out)
}

#[cfg(test)]
mod call_parser_tests {
    //! Unit coverage for the Slice-11 CALL argument parser rewritten
    //! to honour single-quoted string literals (see [`parse_call`] +
    //! [`parse_call_args`]). Ensures commas / parens inside `'...'`
    //! are literal, that `''` is decoded to a single quote, and that
    //! unterminated strings and malformed tokens surface the
    //! documented error taxonomy.
    use super::{parse_call, parse_call_args};
    use crate::projections::Value;
    use crate::sql::SqlError;

    // ---- happy-path regressions (well-formed CALLs stay working) --

    #[test]
    fn zero_arg_call_still_parses() {
        let (schema, procedure, args) =
            parse_call("CALL wasmos.system.refresh()").expect("parse");
        assert_eq!(schema, "wasmos.system");
        assert_eq!(procedure, "refresh");
        assert!(args.is_empty());
    }

    #[test]
    fn quoted_fqn_zero_arg_still_parses() {
        let (schema, procedure, args) =
            parse_call("CALL \"wasmos.components.list\"()").expect("parse");
        assert_eq!(schema, "wasmos.components");
        assert_eq!(procedure, "list");
        assert!(args.is_empty());
    }

    #[test]
    fn single_quoted_single_arg_still_parses() {
        let (_s, _p, args) =
            parse_call("CALL mock.demo.echo('hello')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "hello"));
    }

    #[test]
    fn three_arg_all_quoted_still_parses() {
        let (_s, _p, args) = parse_call(
            "CALL wasmos.capabilities.grant('user:alice', 'wasmos:component-manager/load', '[]')",
        )
        .expect("parse");
        assert_eq!(args.len(), 3);
        assert!(matches!(&args[0], Value::String(s) if s == "user:alice"));
        assert!(matches!(&args[1], Value::String(s) if s == "wasmos:component-manager/load"));
        assert!(matches!(&args[2], Value::String(s) if s == "[]"));
    }

    #[test]
    fn integer_and_null_and_float_args_decode() {
        let (_s, _p, args) =
            parse_call("CALL mock.demo.echo('x', 42, 3.5, NULL, null)")
                .expect("parse");
        assert_eq!(args.len(), 5);
        assert!(matches!(&args[0], Value::String(s) if s == "x"));
        assert!(matches!(&args[1], Value::S64(42)));
        assert!(matches!(&args[2], Value::F64(v) if (v - 3.5).abs() < 1e-9));
        assert!(matches!(args[3], Value::Null));
        assert!(matches!(args[4], Value::Null));
    }

    // ---- the S1/S3 workaround-motivating cases -------------------

    #[test]
    fn comma_inside_single_quoted_string_is_literal() {
        // Motivating case: scheduler triggers + authority constraint
        // JSON literals both carry commas.
        let (_s, _p, args) = parse_call("CALL foo.bar('a,b,c')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "a,b,c"));
    }

    #[test]
    fn double_single_quote_escapes_embedded_quote() {
        // SQL-standard escape: `'it''s ok'` → `it's ok`.
        let (_s, _p, args) = parse_call("CALL foo.bar('it''s ok')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "it's ok"));
    }

    #[test]
    fn multi_arg_with_commas_inside_strings() {
        let (_s, _p, args) =
            parse_call("CALL foo.bar('a,b', 'c,d', 3)").expect("parse");
        assert_eq!(args.len(), 3);
        assert!(matches!(&args[0], Value::String(s) if s == "a,b"));
        assert!(matches!(&args[1], Value::String(s) if s == "c,d"));
        assert!(matches!(&args[2], Value::S64(3)));
    }

    #[test]
    fn scheduler_cron_trigger_json_round_trips() {
        // The exact shape scheduler S1 comments out — cron trigger
        // JSON with a comma-bearing value.
        let sql = "CALL wasmos.scheduler.schedule('nightly', 'wasmos.system.refresh', '[]', '{\"kind\":\"cron\",\"value\":\"0 3 * * *\"}')";
        let (_s, _p, args) = parse_call(sql).expect("parse");
        assert_eq!(args.len(), 4);
        assert!(matches!(&args[3], Value::String(s) if s == "{\"kind\":\"cron\",\"value\":\"0 3 * * *\"}"));
    }

    #[test]
    fn authority_constraints_json_round_trips() {
        // The exact shape authority S3 comments out.
        let sql = "CALL wasmos.capabilities.grant('user:dave', 'wasmos:component-manager/instantiate', '[{\"key\":\"env\",\"value\":\"prod\"}]')";
        let (_s, _p, args) = parse_call(sql).expect("parse");
        assert_eq!(args.len(), 3);
        assert!(
            matches!(&args[2], Value::String(s) if s == "[{\"key\":\"env\",\"value\":\"prod\"}]")
        );
    }

    #[test]
    fn paren_inside_single_quoted_string_is_literal() {
        // The close-paren scan is quote-aware too — a `)` inside a
        // string must not close the argument list.
        let (_s, _p, args) =
            parse_call("CALL foo.bar('a(b)c', 1)").expect("parse");
        assert_eq!(args.len(), 2);
        assert!(matches!(&args[0], Value::String(s) if s == "a(b)c"));
        assert!(matches!(&args[1], Value::S64(1)));
    }

    // ---- error taxonomy -----------------------------------------

    #[test]
    fn unterminated_string_is_syntax_error() {
        let err = parse_call("CALL foo.bar('unclosed").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn unterminated_string_mid_arglist_is_syntax_error() {
        // Odd number of `'` chars — the second arg opens but never
        // closes. Should surface as Syntax, not InvalidArgument.
        // `find_unquoted` returns None for `)` because the string never
        // closes, so `parse_call` fails at the paren scan first.
        let err = parse_call("CALL foo.bar('ok', 'not-ok)").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn malformed_bare_token_is_invalid_argument() {
        // Token that isn't a string, number, or NULL. Preserves the
        // existing "cannot parse CALL argument" wording.
        let err = parse_call_args("bogus").expect_err("must error");
        match err {
            SqlError::InvalidArgument(msg) => {
                assert!(msg.contains("cannot parse CALL argument"), "msg: {msg}");
            }
            other => panic!("expected InvalidArgument, got {other:?}"),
        }
    }

    #[test]
    fn missing_open_paren_is_syntax_error() {
        let err = parse_call("CALL wasmos.system.refresh").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn missing_close_paren_is_syntax_error() {
        let err = parse_call("CALL wasmos.system.refresh(").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn trailing_tokens_after_close_paren_are_syntax_error() {
        let err = parse_call("CALL foo.bar() extra").expect_err("must error");
        assert!(matches!(err, SqlError::Syntax(_)), "got {err:?}");
    }

    #[test]
    fn trailing_semicolon_still_ok() {
        let (_s, _p, args) =
            parse_call("CALL foo.bar('a,b') ; ").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s == "a,b"));
    }

    #[test]
    fn empty_quoted_string_decodes_to_empty() {
        let (_s, _p, args) = parse_call("CALL foo.bar('')").expect("parse");
        assert_eq!(args.len(), 1);
        assert!(matches!(&args[0], Value::String(s) if s.is_empty()));
    }
}
