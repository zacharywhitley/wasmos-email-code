//! Path B 3.9 Option 1 piece 3 (2026-09-27) — minimal WIT
//! signature-string parser.
//!
//! Parses the printable WIT signature `emit_func_sig` produces
//! (in `wasm-cm/crates/wasmcm-tools-core/src/ir_helpers.rs`)
//! into a typed [`ParsedFuncSig`]. Handles the primitive-value
//! surface + a few common composed shapes (`list<T>`,
//! `option<T>`, `result<T, E>` with primitive T/E). Complex
//! nested types (`record`, `variant`, resolved `type-<N>`)
//! degrade to `Unknown` — callers fall back to codec.rs's
//! scalar-only path in that case.
//!
//! The parser is deliberately conservative: it returns `None`
//! from [`parse`] on any shape we're not sure how to decode
//! correctly. False-negatives (returning None for a
//! technically-parseable signature) are fine because the
//! caller has a scalar-only fallback. False-positives
//! (wrongly typing a signature) would corrupt the wire, so
//! the parser errs toward "give up cleanly."
//!
//! The parser is host-testable and has no wasm-bindgen
//! dependency — the WIT syntax is the same on all targets.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

extern crate alloc;

/// A parsed WIT function signature — arguments + optional
/// return. Argument names are dropped (unused for
/// lift/lower).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFuncSig {
    pub params: Vec<WitType>,
    pub result: Option<WitType>,
}

/// The subset of WIT types this parser handles. `Unknown`
/// covers the "we saw a token we don't know how to decode"
/// case — callers should treat a signature containing
/// `Unknown` as "fall back to scalar-only encoding".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WitType {
    Bool,
    S8,
    S16,
    S32,
    S64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Char,
    String,
    List(Box<WitType>),
    Option(Box<WitType>),
    Result {
        ok: Option<Box<WitType>>,
        err: Option<Box<WitType>>,
    },
    Tuple(Vec<WitType>),
    /// Path B Option 1 piece 5 (2026-09-27) — a WIT `variant`
    /// with its case list. Ordered — case_index at
    /// value-to-component lower time is the position of the
    /// matching case label. Payload is Some for cases that
    /// carry data, None for payloadless cases.
    Variant(Vec<VariantCase>),
    /// A WIT `enum` with its case labels, ordered. case_index
    /// at lower time is the position of the matching label.
    Enum(Vec<String>),
    /// A WIT `record` with its fields in declaration order.
    /// Flat lowering / lifting concatenates each field's flat
    /// slots — no discriminant, no padding between fields.
    Record(Vec<RecordField>),
    /// Any WIT shape this parser doesn't know how to decode —
    /// resolved type refs (`type-<idx>`), records, resources,
    /// streams, futures. Callers fall back to the scalar-only
    /// path when they see this arm.
    Unknown,
}

/// Path B Option 1 piece 5 — one arm of a WIT `variant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantCase {
    /// The case label (e.g. `"some"`, `"ok"`, `"connection-refused"`).
    pub name: String,
    /// The case's payload type, or `None` for a payloadless case.
    pub payload: Option<Box<WitType>>,
}

/// One field of a WIT `record`. Follow-on to piece 5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordField {
    pub name: String,
    pub ty: WitType,
}

impl WitType {
    /// If this type is a `Variant`, return the case index for
    /// `label`. Returns `None` for a non-variant type or an
    /// unknown label. `case_index` is 0-based per the WIT
    /// canonical ABI.
    #[must_use]
    pub fn variant_case_index(&self, label: &str) -> Option<u32> {
        if let WitType::Variant(cases) = self {
            cases.iter().position(|c| c.name == label).map(|i| i as u32)
        } else {
            None
        }
    }

    /// If this type is an `Enum`, return the case index for
    /// `label`. Returns `None` for a non-enum type or unknown
    /// label.
    #[must_use]
    pub fn enum_case_index(&self, label: &str) -> Option<u32> {
        if let WitType::Enum(cases) = self {
            cases.iter().position(|c| c == label).map(|i| i as u32)
        } else {
            None
        }
    }
}

impl WitType {
    /// True when this type + all nested types are ones the
    /// parser knows how to type. If the signature contains
    /// `Unknown` anywhere, `is_fully_known` returns false and
    /// the caller falls back.
    #[must_use]
    pub fn is_fully_known(&self) -> bool {
        match self {
            WitType::Unknown => false,
            WitType::List(inner) | WitType::Option(inner) => inner.is_fully_known(),
            WitType::Result { ok, err } => {
                ok.as_deref().map_or(true, WitType::is_fully_known)
                    && err.as_deref().map_or(true, WitType::is_fully_known)
            }
            WitType::Tuple(items) => items.iter().all(WitType::is_fully_known),
            WitType::Variant(cases) => cases.iter().all(|c| {
                c.payload.as_deref().map_or(true, WitType::is_fully_known)
            }),
            WitType::Record(fields) => {
                fields.iter().all(|f| f.ty.is_fully_known())
            }
            _ => true,
        }
    }
}

impl ParsedFuncSig {
    /// True when every param + the (optional) result is
    /// `is_fully_known`. Path B 3.9 Option 1 piece 4 gates
    /// canonical-ABI lowering on this predicate.
    #[must_use]
    pub fn is_fully_known(&self) -> bool {
        self.params.iter().all(WitType::is_fully_known)
            && self
                .result
                .as_ref()
                .map_or(true, WitType::is_fully_known)
    }
}

/// Parse a WIT signature string like `"func()"` or `"func(a:
/// string, b: u32) -> u32"`. Returns `None` on any parse
/// failure — the caller should fall back to the scalar-only
/// codec path.
#[must_use]
pub fn parse(signature: &str) -> Option<ParsedFuncSig> {
    let s = signature.trim();
    // Optional leading `func` keyword.
    let after_func = s.strip_prefix("func").unwrap_or(s).trim_start();
    // Skip an optional `/* async */` block from emit_func_sig.
    let after_func = strip_async_marker(after_func).trim_start();
    // Params are `( ... )`.
    let rest = after_func.strip_prefix('(')?;
    let (params_str, tail) = split_at_matching_close(rest, '(', ')')?;
    let params = if params_str.trim().is_empty() {
        Vec::new()
    } else {
        parse_params(params_str)?
    };
    // Optional `-> T`.
    let tail = tail.trim_start();
    let result = if let Some(after_arrow) = tail.strip_prefix("->") {
        Some(parse_type(after_arrow.trim())?)
    } else {
        None
    };
    Some(ParsedFuncSig { params, result })
}

fn strip_async_marker(s: &str) -> &str {
    if let Some(rest) = s.strip_prefix("/* async */") {
        rest
    } else {
        s
    }
}

/// Find the position of the closing paren that matches the
/// implicit leading (already-stripped) opener. Returns
/// `(inside, tail)` splitting at that paren. Handles nested
/// `open`s recursively.
fn split_at_matching_close(
    s: &str,
    open: char,
    close: char,
) -> Option<(&str, &str)> {
    let mut depth: i32 = 1;
    for (i, ch) in s.char_indices() {
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                let (inside, tail) = s.split_at(i);
                return Some((inside, &tail[close.len_utf8()..]));
            }
        }
    }
    None
}

fn parse_params(s: &str) -> Option<Vec<WitType>> {
    let mut out = Vec::new();
    for part in split_top_level(s, ',') {
        // Each param is `name: T`.
        let (_name, ty_str) = part.split_once(':')?;
        out.push(parse_type(ty_str.trim())?);
    }
    Some(out)
}

/// Split `s` at the top-level delimiter `delim` — occurrences
/// inside matched `<...>`, `(...)`, or `{...}` are ignored.
/// Empty tail after a trailing delim is dropped.
fn split_top_level(s: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut depth_angle: i32 = 0;
    let mut depth_paren: i32 = 0;
    let mut depth_brace: i32 = 0;
    for ch in s.chars() {
        match ch {
            '<' => {
                depth_angle += 1;
                buf.push(ch);
            }
            '>' => {
                depth_angle -= 1;
                buf.push(ch);
            }
            '(' => {
                depth_paren += 1;
                buf.push(ch);
            }
            ')' => {
                depth_paren -= 1;
                buf.push(ch);
            }
            '{' => {
                depth_brace += 1;
                buf.push(ch);
            }
            '}' => {
                depth_brace -= 1;
                buf.push(ch);
            }
            c if c == delim
                && depth_angle == 0
                && depth_paren == 0
                && depth_brace == 0 =>
            {
                out.push(buf.trim().to_string());
                buf.clear();
            }
            _ => buf.push(ch),
        }
    }
    let last = buf.trim();
    if !last.is_empty() {
        out.push(last.to_string());
    }
    out
}

fn parse_type(s: &str) -> Option<WitType> {
    let s = s.trim();
    // Simple primitives first.
    match s {
        "bool" => return Some(WitType::Bool),
        "s8" => return Some(WitType::S8),
        "s16" => return Some(WitType::S16),
        "s32" => return Some(WitType::S32),
        "s64" => return Some(WitType::S64),
        "u8" => return Some(WitType::U8),
        "u16" => return Some(WitType::U16),
        "u32" => return Some(WitType::U32),
        "u64" => return Some(WitType::U64),
        "f32" | "float32" => return Some(WitType::F32),
        "f64" | "float64" => return Some(WitType::F64),
        "char" => return Some(WitType::Char),
        "string" => return Some(WitType::String),
        _ => {}
    }
    // Composed shapes.
    if let Some(inner) = s.strip_prefix("list<").and_then(|r| r.strip_suffix('>')) {
        return parse_type(inner).map(|t| WitType::List(Box::new(t)));
    }
    if let Some(inner) = s.strip_prefix("option<").and_then(|r| r.strip_suffix('>')) {
        return parse_type(inner).map(|t| WitType::Option(Box::new(t)));
    }
    if let Some(inner) = s.strip_prefix("result<").and_then(|r| r.strip_suffix('>')) {
        return parse_result_body(inner);
    }
    // `result` with no type args — a `result<_, _>`.
    if s == "result" {
        return Some(WitType::Result {
            ok: None,
            err: None,
        });
    }
    if let Some(inner) = s.strip_prefix("tuple<").and_then(|r| r.strip_suffix('>')) {
        let items: Option<Vec<WitType>> =
            split_top_level(inner, ',').into_iter().map(|t| parse_type(&t)).collect();
        return items.map(WitType::Tuple);
    }
    // Path B Option 1 piece 5 — variant + enum inline syntax.
    // `variant { case1, case2(u32), case3 }` and
    // `enum { a, b, c }`. Case order is significant — the
    // canonical-ABI discriminant is the position within the
    // brace-delimited list.
    if let Some(inner) =
        s.strip_prefix("variant").and_then(|r| trim_braces(r.trim_start()))
    {
        return parse_variant_body(inner);
    }
    if let Some(inner) =
        s.strip_prefix("enum").and_then(|r| trim_braces(r.trim_start()))
    {
        return parse_enum_body(inner);
    }
    if let Some(inner) =
        s.strip_prefix("record").and_then(|r| trim_braces(r.trim_start()))
    {
        return parse_record_body(inner);
    }
    // Everything else — resolved refs, resources, streams,
    // futures — degrades to Unknown so callers can fall back
    // gracefully.
    Some(WitType::Unknown)
}

fn parse_record_body(inner: &str) -> Option<WitType> {
    let mut fields = Vec::new();
    for part in split_top_level(inner, ',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        // Field is `name: T`.
        let (name, ty_str) = part.split_once(':')?;
        fields.push(RecordField {
            name: name.trim().to_string(),
            ty: parse_type(ty_str.trim())?,
        });
    }
    Some(WitType::Record(fields))
}

/// Strip a `{ ... }` wrapping — returns the inner text.
fn trim_braces(s: &str) -> Option<&str> {
    let s = s.trim();
    let inner = s.strip_prefix('{')?.strip_suffix('}')?;
    Some(inner.trim())
}

fn parse_variant_body(inner: &str) -> Option<WitType> {
    let mut cases = Vec::new();
    for part in split_top_level(inner, ',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        // Case is either `name` (payloadless) or `name(T)`.
        if let Some(open) = part.find('(') {
            let name = part[..open].trim().to_string();
            let after_open = &part[open + 1..];
            let payload_str = after_open.strip_suffix(')')?.trim();
            let payload = if payload_str.is_empty() {
                None
            } else {
                Some(Box::new(parse_type(payload_str)?))
            };
            cases.push(VariantCase { name, payload });
        } else {
            cases.push(VariantCase {
                name: part.to_string(),
                payload: None,
            });
        }
    }
    Some(WitType::Variant(cases))
}

fn parse_enum_body(inner: &str) -> Option<WitType> {
    let cases: Vec<String> = split_top_level(inner, ',')
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .collect();
    Some(WitType::Enum(cases))
}

fn parse_result_body(inner: &str) -> Option<WitType> {
    // Shapes: `result<T>`, `result<T, E>`, `result<_, E>`,
    // `result<T, _>`. `_` means "no payload for that arm".
    let parts: Vec<String> = split_top_level(inner, ',');
    match parts.as_slice() {
        [ok] => {
            let ok_ty = parse_type(ok)?;
            Some(WitType::Result {
                ok: Some(Box::new(ok_ty)),
                err: None,
            })
        }
        [ok, err] => {
            let ok_ty = if ok.trim() == "_" {
                None
            } else {
                Some(Box::new(parse_type(ok)?))
            };
            let err_ty = if err.trim() == "_" {
                None
            } else {
                Some(Box::new(parse_type(err)?))
            };
            Some(WitType::Result { ok: ok_ty, err: err_ty })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_args_no_return() {
        let sig = parse("func()").unwrap();
        assert_eq!(sig.params, Vec::<WitType>::new());
        assert_eq!(sig.result, None);
        assert!(sig.is_fully_known());
    }

    #[test]
    fn no_args_with_return() {
        let sig = parse("func() -> u32").unwrap();
        assert_eq!(sig.result, Some(WitType::U32));
        assert!(sig.is_fully_known());
    }

    #[test]
    fn args_only_primitives() {
        let sig = parse("func(a: string, b: u32) -> u64").unwrap();
        assert_eq!(sig.params, vec![WitType::String, WitType::U32]);
        assert_eq!(sig.result, Some(WitType::U64));
        assert!(sig.is_fully_known());
    }

    #[test]
    fn all_scalars() {
        let sig = parse(
            "func(a: bool, b: s8, c: s16, d: s32, e: s64, f: u8, g: u16, \
             h: u32, i: u64, j: f32, k: f64, l: char) -> bool",
        )
        .unwrap();
        assert_eq!(sig.params.len(), 12);
        assert!(sig.is_fully_known());
    }

    #[test]
    fn list_of_prim() {
        let sig = parse("func(a: list<u8>) -> list<string>").unwrap();
        assert_eq!(sig.params, vec![WitType::List(Box::new(WitType::U8))]);
        assert_eq!(
            sig.result,
            Some(WitType::List(Box::new(WitType::String)))
        );
    }

    #[test]
    fn option_and_result() {
        let sig = parse(
            "func(a: option<u32>) -> result<string, u8>",
        )
        .unwrap();
        assert_eq!(
            sig.params,
            vec![WitType::Option(Box::new(WitType::U32))]
        );
        assert_eq!(
            sig.result,
            Some(WitType::Result {
                ok: Some(Box::new(WitType::String)),
                err: Some(Box::new(WitType::U8)),
            })
        );
    }

    #[test]
    fn result_with_underscore_placeholders() {
        let sig = parse("func() -> result<_, u32>").unwrap();
        assert_eq!(
            sig.result,
            Some(WitType::Result {
                ok: None,
                err: Some(Box::new(WitType::U32)),
            })
        );
    }

    #[test]
    fn tuple_of_prims() {
        let sig = parse("func() -> tuple<u32, string>").unwrap();
        assert_eq!(
            sig.result,
            Some(WitType::Tuple(vec![WitType::U32, WitType::String]))
        );
    }

    #[test]
    fn unknown_ref_degrades_to_unknown() {
        // A `type-42` opaque ref (unresolvable at parse time)
        // decays to WitType::Unknown; is_fully_known → false.
        let sig = parse("func(a: type-42) -> u32").unwrap();
        assert_eq!(sig.params, vec![WitType::Unknown]);
        assert!(!sig.is_fully_known());
    }

    #[test]
    fn nested_list_of_option() {
        let sig = parse("func() -> list<option<u32>>").unwrap();
        assert_eq!(
            sig.result,
            Some(WitType::List(Box::new(WitType::Option(Box::new(
                WitType::U32
            )))))
        );
        assert!(sig.is_fully_known());
    }

    #[test]
    fn async_marker_stripped() {
        let sig = parse("func /* async */ (a: u32) -> u32").unwrap();
        assert_eq!(sig.params, vec![WitType::U32]);
    }

    #[test]
    fn malformed_signature_returns_none() {
        // Missing paren pair.
        assert!(parse("func(").is_none());
        assert!(parse("func(a: u32").is_none());
        // Bad param — no `:` in `name: type`.
        assert!(parse("func(bare)").is_none());
    }

    // ---- Path B Option 1 piece 5: variant + enum parsing ----

    #[test]
    fn variant_no_payloads_parses() {
        let sig = parse(
            "func(a: variant { one, two, three }) -> u32",
        )
        .unwrap();
        match &sig.params[0] {
            WitType::Variant(cases) => {
                assert_eq!(cases.len(), 3);
                assert_eq!(cases[0].name, "one");
                assert_eq!(cases[1].name, "two");
                assert_eq!(cases[2].name, "three");
                assert!(cases.iter().all(|c| c.payload.is_none()));
            }
            other => panic!("expected Variant, got {other:?}"),
        }
        assert!(sig.is_fully_known());
    }

    #[test]
    fn variant_with_payloads_parses() {
        let sig = parse(
            "func(a: variant { none, some(u32), err(string) }) -> u32",
        )
        .unwrap();
        match &sig.params[0] {
            WitType::Variant(cases) => {
                assert_eq!(cases.len(), 3);
                assert_eq!(cases[0].name, "none");
                assert!(cases[0].payload.is_none());
                assert_eq!(cases[1].name, "some");
                assert_eq!(*cases[1].payload.as_deref().unwrap(), WitType::U32);
                assert_eq!(cases[2].name, "err");
                assert_eq!(
                    *cases[2].payload.as_deref().unwrap(),
                    WitType::String
                );
            }
            other => panic!("expected Variant, got {other:?}"),
        }
    }

    #[test]
    fn variant_case_index_lookup() {
        let sig =
            parse("func(a: variant { alpha, beta, gamma }) -> u32").unwrap();
        let ty = &sig.params[0];
        assert_eq!(ty.variant_case_index("alpha"), Some(0));
        assert_eq!(ty.variant_case_index("beta"), Some(1));
        assert_eq!(ty.variant_case_index("gamma"), Some(2));
        assert_eq!(ty.variant_case_index("delta"), None);
        // Non-variant types return None.
        assert_eq!(WitType::U32.variant_case_index("alpha"), None);
    }

    #[test]
    fn enum_parses() {
        let sig = parse("func(a: enum { red, green, blue }) -> u32").unwrap();
        match &sig.params[0] {
            WitType::Enum(cases) => {
                assert_eq!(cases, &["red", "green", "blue"]);
            }
            other => panic!("expected Enum, got {other:?}"),
        }
    }

    #[test]
    fn enum_case_index_lookup() {
        let sig = parse("func(a: enum { red, green, blue }) -> u32").unwrap();
        let ty = &sig.params[0];
        assert_eq!(ty.enum_case_index("red"), Some(0));
        assert_eq!(ty.enum_case_index("green"), Some(1));
        assert_eq!(ty.enum_case_index("blue"), Some(2));
        assert_eq!(ty.enum_case_index("purple"), None);
    }

    #[test]
    fn record_parses() {
        let sig =
            parse("func(a: record { x: u32, y: string }) -> u32").unwrap();
        match &sig.params[0] {
            WitType::Record(fields) => {
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[0].name, "x");
                assert_eq!(fields[0].ty, WitType::U32);
                assert_eq!(fields[1].name, "y");
                assert_eq!(fields[1].ty, WitType::String);
            }
            other => panic!("expected Record, got {other:?}"),
        }
        assert!(sig.is_fully_known());
    }

    #[test]
    fn nested_record_in_option() {
        let sig = parse(
            "func() -> option<record { code: s32, msg: string }>",
        )
        .unwrap();
        match sig.result {
            Some(WitType::Option(inner)) => match *inner {
                WitType::Record(fields) => assert_eq!(fields.len(), 2),
                other => panic!("expected inner Record, got {other:?}"),
            },
            other => panic!("expected Option, got {other:?}"),
        }
    }
}
